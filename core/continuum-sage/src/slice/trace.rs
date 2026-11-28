//! A run of the lane as data: every causal input the lane saw (needs, arrivals, steps, switches, fetches,
//! completions) and what it did, in order, timed from the run's start. A trace is fitted into a workload
//! ([`super::sim::Workload::fit`]) and drives the simulator, where any lane algorithm is compared on the load a live
//! node actually carried. (A different algorithm decides differently, so the recorded steps after its first
//! divergence never happened under it: algorithms are compared through the fitted workload, never the raw trace.)
//! The decisions themselves replay through the decider's own records (`decide::replay`).

use std::time::Duration;

use crate::component::Need;



/// One thing the lane saw, or did.
#[derive(Debug, Clone, PartialEq)]
pub enum Event<K> {
    Need(K, Need),
    Ready(K),
    Done(K),
    Stepped(K, Duration),
    Switched(K, Duration),
    /// Her KV came back on the device in this long, measured: the whole copy, whether or not a slice hid it.
    Fetched(K, Duration),
    /// What it did at a step boundary.
    Decide(Next<K>),
}

/// One event, at its offset from the run's start: every input carries its own time, so a fitted workload never
/// infers an arrival's time from the decision before it.
#[derive(Debug, Clone, PartialEq)]
pub struct Timed<K> {
    pub at: Duration,
    pub event: Event<K>,
}

/// A run, in order.
#[derive(Debug, Clone, Default)]
pub struct Trace<K> {
    /// The lane algorithm that ran it.
    pub control: &'static str,
    pub events: Vec<Timed<K>>,
}


/// What the lane did at a step boundary, as the trace records it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Next<K> {
    /// The running mind took the next step.
    Continue,
    /// This mind was brought in (from another, or onto an idle engine) and stepped.
    Switch(K),
    /// Nobody was ready.
    Idle,
}
