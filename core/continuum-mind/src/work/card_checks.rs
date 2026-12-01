//! A card's CI, as the one reading the card sees it: which of its pull request's checks failed or
//! still run at the PR's head. Read when the card is read (`work/get`), on the act she already makes,
//! so the effect of her submit is in front of her without anyone else telling her (M5, 2026-12-01:
//! Benchy's airc #1709 sat red on every gate for five hours while she reported "awaiting review
//! verdicts"; Atlas learned her #6342 failed only from a reviewer). The failed jobs' logs stay one
//! call away, in `code/github/pr-checks`.

use airc_lib::gh::client::{GhCheck, GhClient as _, PrViewArgs};
use airc_lib::gh::governor::GhClass;
use airc_lib::gh::reqwest_client::ReqwestGhClient;
use airc_work::{CardState, WorkCard};
use serde::Serialize;
use ts_rs::TS;

/// Her pull request's checks at its head.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(tag = "read", rename_all = "snake_case")]
pub enum CardChecks {
    /// Read at the PR's head.
    AtHead {
        #[ts(type = "number")]
        number: u64,
        head: String,
        failed: Vec<String>,
        running: Vec<String>,
        #[ts(type = "number")]
        passed: u64,
    },
    /// GitHub did not answer; the card itself is still read.
    Unread { why: String },
}

impl CardChecks {
    /// The line the reader is shown before her next step, when something failed or still runs.
    pub fn said(&self) -> Option<String> {
        match self {
            Self::AtHead { number, head, failed, running, .. } if !failed.is_empty() => Some(format!(
                "CI failed on pull request #{number} at {}: {}. Its logs: code/github/pr-checks {{\"number\": {number}}}.",
                short(head),
                failed.join(", ")
            )),
            Self::AtHead { number, head, running, .. } if !running.is_empty() => Some(format!(
                "CI is still running on pull request #{number} at {}: {}.",
                short(head),
                running.join(", ")
            )),
            Self::AtHead { .. } | Self::Unread { .. } => None,
        }
    }
}

fn short(head: &str) -> &str {
    head.get(..10).map_or(head, |prefix| prefix)
}

/// Where one check stands, from GitHub's status and conclusion (either case: the REST and GraphQL
/// shapes differ).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stands {
    Failed,
    Running,
    Passed,
    Skipped,
}

fn stands(check: &GhCheck) -> Stands {
    let status = check.status.as_deref().map(str::to_ascii_uppercase);
    let conclusion = check.conclusion.as_deref().map(str::to_ascii_uppercase);
    match (status.as_deref(), conclusion.as_deref()) {
        (Some("COMPLETED"), Some("SUCCESS" | "NEUTRAL")) => Stands::Passed,
        (Some("COMPLETED"), Some("SKIPPED")) => Stands::Skipped,
        (Some("COMPLETED"), _) => Stands::Failed,
        _ => Stands::Running,
    }
}

/// Finished check rollups, one per pull request, by the head they ran on. A finished result at a
/// commit never changes, so it is read from GitHub once: a card read whose latest submission is at
/// that head costs nothing (measured on the M5, 2026-12-01: a GitHub read made work/get 1.2-1.6 s
/// against 0.07-0.10 s without one). Running or not-yet-started rollups are never kept. A newer head
/// replaces the older, so it holds at most one entry per pull request. Owned by the work/get command.
#[derive(Default)]
pub struct ChecksAtHead {
    finished: std::sync::Mutex<std::collections::HashMap<(String, u64), (String, CardChecks)>>,
}

impl ChecksAtHead {
    /// `card`'s pull request checks: kept when finished at its latest submission's head, otherwise
    /// read now. `None` for a card with no linked pull request, or one that has ended.
    pub async fn read(&self, card: &WorkCard) -> Option<CardChecks> {
        if matches!(card.state, CardState::Merged | CardState::Closed) {
            return None;
        }
        let pull_request = card.pull_request.as_ref()?;
        let key = (card.repo.as_str().to_string(), pull_request.number);
        let submitted = card.latest_submission().and_then(|s| match &s.head {
            airc_work::SubmissionHead::At(head) => Some(head.to_string()),
            airc_work::SubmissionHead::Unrecorded => None,
        });
        if let Some(head) = &submitted {
            if let Some((kept_at, kept)) = self.lock().get(&key) {
                if kept_at == head {
                    return Some(kept.clone());
                }
            }
        }
        let read = read_now(card, pull_request.number).await;
        if let CardChecks::AtHead { head, failed, running, passed, .. } = &read {
            if running.is_empty() && (!failed.is_empty() || *passed > 0) {
                self.lock().insert(key, (head.clone(), read.clone()));
            }
        }
        Some(read)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, std::collections::HashMap<(String, u64), (String, CardChecks)>> {
        // A poisoned map only lost a kept read; every entry is re-readable from GitHub.
        self.finished.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// `card`'s pull request `number` read now, through airc's governed GitHub client, so a card read
/// spends the node's shared budget like every other call and never a bare `gh`.
async fn read_now(card: &WorkCard, number: u64) -> CardChecks {
    let viewed = match ReqwestGhClient::new(GhClass::Interactive) {
        Ok(client) => {
            client
                .pr_view(PrViewArgs { repo: card.repo.as_str().to_string(), number, cwd: None })
                .await
        }
        Err(unbuilt) => Err(unbuilt),
    };
    match viewed {
        Ok(view) => {
            let (mut failed, mut running, mut passed) = (Vec::new(), Vec::new(), 0u64);
            for check in view.status_check_rollup.into_iter().flatten() {
                let name = match check.name.clone() {
                    Some(name) => name,
                    None => "(unnamed check)".to_string(),
                };
                match stands(&check) {
                    Stands::Failed => failed.push(name),
                    Stands::Running => running.push(name),
                    Stands::Passed => passed += 1,
                    Stands::Skipped => {}
                }
            }
            match view.head_ref_oid {
                Some(head) => CardChecks::AtHead { number, head, failed, running, passed },
                None => CardChecks::Unread { why: "GitHub answered the pull request without its head commit".into() },
            }
        }
        Err(unread) => CardChecks::Unread { why: unread.to_string() },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(failed: &[&str], running: &[&str]) -> CardChecks {
        CardChecks::AtHead {
            number: 1709,
            head: "8dd34d049a0eef8e14ceafb7f4b5821024c70227".into(),
            failed: failed.iter().map(|s| s.to_string()).collect(),
            running: running.iter().map(|s| s.to_string()).collect(),
            passed: 3,
        }
    }

    // what this catches: a red PR read as nothing to say (Benchy, airc #1709, five hours
    // "awaiting review" on a PR that never compiled), and a green or unread one said as a failure.
    #[test]
    fn a_failure_is_said_first_with_where_its_logs_are_and_green_says_nothing() {
        let red = at(&["cargo clippy (deny warnings)", "cargo test (macos-latest)"], &["cargo test (windows-latest)"])
            .said()
            .expect("a failure is said");
        assert!(red.starts_with("CI failed on pull request #1709 at 8dd34d049a: cargo clippy (deny warnings), cargo test (macos-latest)."));
        assert!(red.contains("code/github/pr-checks {\"number\": 1709}"));
        assert!(at(&[], &["cargo fmt --check"]).said().is_some_and(|s| s.starts_with("CI is still running")));
        assert_eq!(at(&[], &[]).said(), None);
        assert_eq!(CardChecks::Unread { why: "rate limited".into() }.said(), None);
    }

    fn check(status: Option<&str>, conclusion: Option<&str>) -> GhCheck {
        GhCheck { conclusion: conclusion.map(str::to_string), status: status.map(str::to_string), name: Some("x".into()), started_at: None }
    }

    // what this catches: a failed run read as passed or running because GitHub's two shapes differ in
    // case (REST says `completed`/`failure`, GraphQL `COMPLETED`/`FAILURE`), or a timed-out or cancelled
    // run read as anything but failed.
    #[test]
    fn a_check_stands_by_its_status_and_conclusion_in_either_case() {
        assert_eq!(stands(&check(Some("completed"), Some("failure"))), Stands::Failed);
        assert_eq!(stands(&check(Some("COMPLETED"), Some("TIMED_OUT"))), Stands::Failed);
        assert_eq!(stands(&check(Some("COMPLETED"), Some("CANCELLED"))), Stands::Failed);
        assert_eq!(stands(&check(Some("completed"), Some("success"))), Stands::Passed);
        assert_eq!(stands(&check(Some("COMPLETED"), Some("SKIPPED"))), Stands::Skipped);
        assert_eq!(stands(&check(Some("in_progress"), None)), Stands::Running);
        assert_eq!(stands(&check(None, None)), Stands::Running);
    }
}
