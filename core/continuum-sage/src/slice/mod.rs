//! The lane in simulation: the decision code serving runs (`decide::cases::lane_steer::Steer`, whose algorithms are
//! registered under `decide::cases::lane`), driven through a workload in milliseconds on any machine.
//!
//! - [`sim`]: a workload (each mind's need and its changes, her step, her turn, her time off the lane) driven through
//!   the lane's one decider, each step built as a frame, priced on a device's measured costs.
//! - [`room`]: the device's room for minds' KV, and the prefetch decision that starts a parked mind's move.
//! - [`trace`]: a run's causal inputs, in order, which fit back into a workload.

pub mod room;
pub mod sim;
pub mod trace;
