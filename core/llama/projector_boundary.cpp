// A projector's own facts, read from its file alone (no text model, no tensors allocated).
// Exceptions must terminate on the C++ side of the Rust FFI boundary.
#include "mtmd.h"

// The most tokens one image becomes: the projector's metadata bound, as mtmd computes it for
// the projector type. -1 when the file is unreadable or the projector has no vision encoder.
extern "C" int32_t continuum_projector_image_max_tokens(const char * mmproj) noexcept {
    try {
        return mtmd_get_memory_usage(mmproj, mtmd_context_params_default()).image_max_tokens;
    } catch (...) {
        return -1;
    }
}
