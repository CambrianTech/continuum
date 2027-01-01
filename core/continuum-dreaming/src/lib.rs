//! continuum-dreaming: gene training on the served weights, one domain with its commands
//! (MODULE-ARCHITECTURE.md section 9.2), cut out of continuum-core (card 2a69e6ba). It builds on the
//! mind and everything below it; core re-exports each module under its old path.
#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used, clippy::panic))]
#![deny(clippy::await_holding_lock, clippy::significant_drop_in_scrutinee)] // clean on 2026-11-08 (#5858 CI); CI's clippy step enforces it

pub use continuum_mind::*;

pub mod modules {
    pub mod dataset;
    pub mod gene_examiner;
    pub mod genome;
    pub mod genome_fitness_sentinel;
    pub mod training_trigger;
}

pub mod commands {
    pub mod dataset;
    pub mod genome;
    pub mod genome_exam_set;
    pub mod genome_recall;
    pub mod genome_share;
    pub mod training_trigger;
    pub use continuum_academy::hf;
}
