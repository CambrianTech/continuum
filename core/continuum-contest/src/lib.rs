//! Selection: the fittest survives (docs/architecture/SELECTION.md). The floor every contest builds on: what a
//! contestant is, what is measured, the history of its trials, how work is assigned, and how two contestants'
//! evidence is compared. Nothing here knows a lane, a gene or a kernel.
//!
//! - [`measure`]: an outcome's measurements, each a bound against its limit or an objective in its unit; no score.
//! - [`trial`]: one assignment of work to a contestant, and who a contestant is.
//! - [`history`]: the ledger of trials, attributed by id, crash-safe through its journal.
//! - [`assign`]: seeded, balanced assignment.
//! - [`differentiator`]: two contestants' evidence in, better, worse, alike or not yet out; [`differentiator::Sequential`]
//!   the first rule.
#![cfg_attr(
    not(test),
    deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)
)]

pub mod assign;
pub mod differentiator;
pub mod history;
pub mod measure;
pub mod trial;

#[cfg(test)]
mod tests;
