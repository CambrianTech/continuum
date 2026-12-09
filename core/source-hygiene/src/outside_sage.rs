//! **A concern is a SAGE component, fed by events. A worker, a loop or a timer written by hand outside SAGE only goes
//! down.**
//!
//! Joel, 2026-12-02: "We should start enforcing OOP, sage workers and event data flow somehow"; "Someone has got to
//! stop this". The same day the block layer was written with readers doing work under locks inline and a pager walking
//! a tree per ask, and the lane's switches were 98% forced by a constant bound (Codex's lane_decisions reader, the
//! 5090 and the M5): each a concern that was not a component with its own worker, stimuli and published state
//! (SAGE.md, "The rule").
//!
//! # The rule
//!
//! Outside `continuum-sage` (the substrate that owns workers, the one `Clock` and timers), production code may not add:
//! - `spawned_workers`: `tokio::spawn(`, `spawn_blocking(`, `thread::spawn(`, `thread::Builder::new(`: a hand-spawned
//!   task or thread instead of a `Component` (the engine gives it the worker);
//! - `timer_loops`: `interval(`, `sleep(`, `sleep_until(`: a tick or a wait on a clock instead of an event its owner
//!   publishes (a component's timers are on the one `Clock`).
//!
//! Each count may only stay or fall; moving a site onto SAGE lowers it.
use super::{lexer::split_code_and_comment, SourceFile, SourceRule, Violation};

/// The substrate that owns workers and time: its own uses are the mechanism, not a bypass of it.
const SUBSTRATE: &str = "core/continuum-sage/";

/// What a line does outside SAGE, if anything.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bypass {
    SpawnedWorker,
    TimerLoop,
}

impl Bypass {
    pub fn name(self) -> &'static str {
        match self {
            Bypass::SpawnedWorker => "spawned_workers",
            Bypass::TimerLoop => "timer_loops",
        }
    }
}

const WORKERS: &[&str] = &[
    "tokio::spawn(",
    "spawn_blocking(",
    "thread::spawn(",
    "thread::Builder::new(",
];
const TIMERS: &[&str] = &["interval(", "sleep(", "sleep_until("];

/// The bypass a line of code makes, if any.
pub fn bypass(code: &str) -> Option<Bypass> {
    if WORKERS.iter().any(|w| code.contains(w)) {
        return Some(Bypass::SpawnedWorker);
    }
    // a word boundary before the call, so `interval(` in `self.check_interval(` is not a timer
    let timer = TIMERS.iter().any(|t| {
        code.match_indices(t).any(|(at, _)| {
            at == 0
                || !code.as_bytes()[at - 1].is_ascii_alphanumeric()
                    && code.as_bytes()[at - 1] != b'_'
        })
    });
    timer.then_some(Bypass::TimerLoop)
}

pub struct OutsideSage;

impl SourceRule for OutsideSage {
    fn name(&self) -> &'static str {
        "outside-sage"
    }

    fn check(&self, file: &SourceFile) -> Vec<Violation> {
        if file.repo.starts_with(SUBSTRATE) {
            return Vec::new();
        }
        file.production_lines()
            .filter_map(|(line_no, line)| {
                let (code, _comment) = split_code_and_comment(line);
                bypass(code).map(|kind| Violation {
                    rule: kind.name(),
                    file: file.repo.clone(),
                    line: line_no,
                    source: code.trim().to_string(),
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scan;

    // what this catches: a new hand-spawned worker or timer loop where a SAGE component belongs (Joel, 2026-12-02).
    // Each count may only stay or fall against the base tree.
    #[test]
    fn workers_and_timers_outside_sage_only_fall() {
        let sites = scan(&[&OutsideSage]);
        for kind in [Bypass::SpawnedWorker, Bypass::TimerLoop] {
            let found: Vec<&Violation> = sites.iter().filter(|v| v.rule == kind.name()).collect();
            crate::ratchet::hold(kind.name(), found.len(), || {
                format!(
                    "{} rose to {}. A concern is a SAGE Component (continuum-sage): it declares its stimuli and outputs and \
                     the engine gives it the worker and timers on the one Clock; a wait ends on an event its owner \
                     publishes (SAGE.md, \"The rule\"). Newest-looking:\n{}",
                    kind.name(),
                    found.len(),
                    found.iter().rev().take(8).map(|v| format!("  {}:{}  {}", v.file, v.line, v.source)).collect::<Vec<_>>().join("\n")
                )
            });
        }
    }

    #[test]
    fn a_bypass_is_read_from_the_call() {
        assert_eq!(
            bypass("let h = tokio::spawn(async move {"),
            Some(Bypass::SpawnedWorker)
        );
        assert_eq!(
            bypass("std::thread::spawn(move || work())"),
            Some(Bypass::SpawnedWorker)
        );
        assert_eq!(
            bypass("tokio::time::sleep(Duration::from_millis(5)).await;"),
            Some(Bypass::TimerLoop)
        );
        assert_eq!(
            bypass("let mut tick = interval(period);"),
            Some(Bypass::TimerLoop)
        );
        assert_eq!(
            bypass("let d = self.check_interval(x);"),
            None,
            "a method named for an interval is not a timer"
        );
        assert_eq!(bypass("let x = 1;"), None);
    }
}
