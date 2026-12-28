// The learning boundary's guard driven on purpose, for shadow.rs's tests only: one call that measures a row and
// then does what `act` says. It is its own object in the boundary's static archive and nothing in the core names
// it, so the linker leaves it out of every binary but the test's.
#include "learn_boundary.h"

#include <stdexcept>

enum continuum_probe_act : int {
    CONTINUUM_PROBE_DONE = 0,
    CONTINUUM_PROBE_REFUSE = 1,
    CONTINUUM_PROBE_THROW = 2, // a std::runtime_error saying `said`
    CONTINUUM_PROBE_THROW_FOREIGN = 3, // an int: no std::exception, so no text
    CONTINUUM_PROBE_NO_MEMORY = 4,
    CONTINUUM_PROBE_OUT_OF_RANGE = 5, // a std::out_of_range saying `said`
    CONTINUUM_PROBE_OWN_TYPE = 6, // an exception type of the probe's own, saying `said`
};

struct continuum_probe_failure : std::runtime_error {
    using std::runtime_error::runtime_error;
};

extern "C" int continuum_boundary_probe(int act, const char *said, const continuum_rows_sink *sink, continuum_thrown *thrown) noexcept {
    return continuum_guarded(*thrown, [&] {
        const continuum_row row{"probe", "probe", nullptr, 1, true};
        sink->row(&row, sink->data); // a row measured before the failure: the caller must not keep it
        switch (act) {
            case CONTINUUM_PROBE_DONE: return true;
            case CONTINUUM_PROBE_REFUSE: return false;
            case CONTINUUM_PROBE_THROW: throw std::runtime_error(said);
            case CONTINUUM_PROBE_THROW_FOREIGN: throw act;
            case CONTINUUM_PROBE_NO_MEMORY: throw std::bad_alloc();
            case CONTINUUM_PROBE_OUT_OF_RANGE: throw std::out_of_range(said);
            case CONTINUUM_PROBE_OWN_TYPE: throw continuum_probe_failure(said);
        }
        throw std::logic_error("probe: an act this file does not know");
    });
}
