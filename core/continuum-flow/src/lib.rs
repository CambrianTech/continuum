//! Work flows through queues, never locks (CONTINUUM-ENGINE.md 4.1c; Joel, 2026-10-28: "Its got to flow or have MANY
//! queues"; "Semaphore really only exists for queue inserts and signals"). The floor SAGE's components, decisions,
//! placer, frame and lane are built on.
//!
//! - Every unit of work has a quality-of-service class ([`Qos`]): interactive, work, utility, background. A higher
//!   class never waits behind a lower one.
//! - A stage is a serial worker with its own bounded queue ([`spawn_stage`]); an owner keeps one waiting unit, and
//!   utility and background queues shed their oldest. A long queue gives every request everyone's latency.
//! - Nobody holds a lock while waiting or working.
//! - [`dataflow`]: topics, latest-state snapshots, ordered event streams and artifacts, each naming the inputs, at
//!   their revisions, it was derived from.
#![cfg_attr(
    not(test),
    deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)
)]
#![deny(clippy::await_holding_lock, clippy::significant_drop_in_scrutinee)]

pub mod clock;
pub mod dataflow;
mod outbox;
mod qos;
mod stage;

pub use outbox::Outbox;
pub use qos::Qos;
pub use stage::{
    spawn_stage, Capacity, Overflow, PushError, Stage, StageInput, StageWorker, Stopped,
};

#[cfg(test)]
mod tests;
