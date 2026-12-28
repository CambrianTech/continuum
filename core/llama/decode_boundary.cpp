// Exceptions must terminate on the C++ side of the Rust FFI boundary.
#include "llama.h"
#include "mtmd.h"
#include <memory>
#include <climits>
#include <cstdio>
#include <exception>
#include <new>
#include <stdexcept>

template<class Work>
static int guarded(Work work, int32_t *result, char *error, size_t capacity) noexcept {
    try {
        *result = work();
        return 0;
    } catch (const std::exception &failure) {
        std::snprintf(error, capacity, "%s", failure.what());
    } catch (...) {
        std::snprintf(error, capacity, "%s", "unknown C++ exception");
    }
    return 1;
}

extern "C" int continuum_llama_decode(llama_context *ctx, llama_batch batch,
        int32_t *result, char *error, size_t capacity) noexcept {
    return guarded([&] { return llama_decode(ctx, batch); }, result, error, capacity);
}

// Deterministic fault injection exercises the same guard without exhausting host RAM.
extern "C" int continuum_decode_boundary_test(int kind, int32_t *result,
        char *error, size_t capacity) noexcept {
    return guarded([&]() -> int32_t {
        switch (kind) {
            case 0: return 2;
            case 1: throw std::bad_alloc();
            case 2: throw std::runtime_error("compute allocation refused");
            default: throw 7;
        }
    }, result, error, capacity);
}

// One borrowed descriptor per visit. Batch construction can allocate too,
// so keep it and the entire step inside the same native exception boundary.
struct visual_batch {
    const mtmd_input_chunk *chunk;
    llama_device_rows *rows;
    int32_t first, count;
    uint32_t local;
    llama_pos start;
    llama_seq_id seq;
    int32_t logits;
};

extern "C" int continuum_visual_decode(llama_context *ctx, const visual_batch *v,
        int32_t *result, char *error, size_t capacity) noexcept {
    return guarded([&]() -> int32_t {
        if (!ctx || !v || !v->chunk || v->count <= 0 || v->first < 0 ||
            v->first > INT32_MAX - (v->count - 1) || v->start < 0 ||
            (v->logits != -1 && v->logits != v->count - 1)) return -1;
        const size_t total = mtmd_input_chunk_get_n_tokens(v->chunk);
        if (v->local > total || size_t(v->count) > total - v->local) return -1;
        using batch_ptr = std::unique_ptr<llama_batch_ext, decltype(&llama_batch_ext_free)>;
        batch_ptr batch(llama_batch_ext_init(ctx), llama_batch_ext_free);
        if (!batch) return -1;
        const mtmd_image_tokens *image = nullptr;
        const llama_token *tokens = nullptr;
        if (v->rows) {
            image = mtmd_input_chunk_get_tokens_image(v->chunk);
            if (!image || !llama_batch_ext_set_device_rows(batch.get(), v->rows)) return -1;
        } else {
            size_t n = 0;
            tokens = mtmd_input_chunk_get_tokens_text(v->chunk, &n);
            if (!tokens || n != total || total > size_t(INT32_MAX - v->start)) return -1;
        }
        for (int32_t i = 0; i < v->count; ++i) {
            const size_t local = size_t(v->local) + i;
            if (image) {
                const auto axis = mtmd_image_tokens_get_decoder_pos(image, v->start, local);
                if ((axis.t | axis.y | axis.x | axis.z) > INT32_MAX) return -1;
                const llama_pos pos[] = { llama_pos(axis.t), llama_pos(axis.y), llama_pos(axis.x), llama_pos(axis.z) };
                if (llama_batch_ext_add_embd_row(batch.get(), v->seq, v->first + i) != i ||
                    !llama_batch_ext_set_pos(batch.get(), i, pos)) return -1;
            } else {
                const llama_pos pos = v->start + llama_pos(local);
                if (llama_batch_ext_add_token(batch.get(), v->seq, tokens[local]) != i ||
                    !llama_batch_ext_set_pos(batch.get(), i, &pos)) return -1;
            }
        }
        if (v->logits >= 0 && !llama_batch_ext_set_output_logits(batch.get(), v->logits, true)) return -1;
        return llama_process(ctx, LLAMA_PROCESS_TYPE_DECODE, batch.get());
    }, result, error, capacity);
}
