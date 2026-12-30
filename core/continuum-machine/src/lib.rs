//! continuum-machine: what this machine has and who holds it — the memory layer of §9.0
//! (docs/architecture/MODULE-ARCHITECTURE.md), cut out of continuum-kernel piece by piece
//! (card 8c8508cf). Every caller moved in the same PR; no alias is left for an old path.
//! It names nothing above itself and links neither airc nor rusqlite.

pub mod duty_cycle;
pub mod disk_pressure;
pub mod disk_relief;
pub mod drives;
pub mod governor;
pub mod hardware_profile;
pub mod paging;
pub mod throughput_class;
pub mod throughput_lease;