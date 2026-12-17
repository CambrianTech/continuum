//! `code/github/<verb>` — the persona's GITHUB COLLABORATION hands (PRs, issues,
//! comments) as typed [`ActionCommand`](crate::sdk_codegen::ActionCommand)s, one per file.
//!
//! ## Why this exists (the executor → teammate line)
//!
//! `code/git/*` gave her LOCAL git (commit, push, diff). But a teammate does not just
//! write code — they open a PR, respond to a review, file and triage issues. That
//! collaboration layer was the gap between a code EXECUTOR and a friendly TEAMMATE
//! (Joel 2026-08-25: "friendly in how code and GitHub work are managed"). These verbs
//! wrap the `gh` CLI — the same hand a human collaborator uses — run in the caller's
//! workspace (which already has the repo + remote), so a PR opens against the right repo.
//!
//! ## Identity + concurrency (same contract as `code/git`)
//!
//! Identity is the AUTHENTICATED caller (`ctx.caller.peer_id`), never a body param. The
//! workspace root is resolved and the `DashMap` guard dropped BEFORE the blocking `gh`
//! shell-out, so a slow `gh` call never holds a shard lock across network I/O.
//!
//! ## Auth
//!
//! `gh` must be installed + authenticated (`gh auth login`) on the host. A missing/uauthed
//! `gh` FAILS LOUD naming the fix — never a silent no-op ([[fallbacks-are-illegal-fail-loud]]).
//!
//! ## Budget
//!
//! Every invocation is reserved first in the account's shared GitHub budget, airc's governor
//! ([`reserve_gh`]): one budget per machine, shared with airc's registry, beacons and PR verbs,
//! so a resident's checks poll and the node's deploy tracker never spend the limit the mesh needs.
//! GitHub's rate-limit replies are read back into the same budget.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::modules::code::CodeState;
use crate::sdk_codegen::{CommandError, DynCommand};

pub mod branch_pull_request;
pub mod card_verdict;
pub mod issue_create;
pub mod merge_gate;
pub mod pr_checks;
pub mod pr_comment;
pub mod pr_create;
pub mod pr_diff;
pub mod pr_head;
pub mod pr_merge;
pub mod pr_view;

use issue_create::CodeGithubIssueCreate;

/// Attribution for GitHub text a CITIZEN writes. Every push and API call goes out under the
/// operator's `gh` account (GitHub has no notion of an agent acting inside one account), so a
/// citizen-authored PR, comment or issue carries a footer naming her by peer id. Citizens
/// hold these verbs exactly as Claude or Codex do (Joel, 2026-09-28: the point is a system
/// that replaces them); attribution is what keeps authorship legible, never a gate.
pub fn attributed(body: String, ctx: &crate::sdk_codegen::Ctx) -> String {
    use crate::routing::auth_policy::CallerSource;
    match ctx.caller.as_ref() {
        Some(c) if matches!(c.source, CallerSource::Airc | CallerSource::LocalPersona) => format!(
            "{body}\n\n---\nAuthored by Continuum citizen `{}` (posted through the operator's GitHub account).",
            c.peer_id
        ),
        _ => body,
    }
}

use pr_checks::CodeGithubPrChecks;
use pr_comment::CodeGithubPrComment;
use pr_create::CodeGithubPrCreate;
use pr_diff::CodeGithubPrDiff;
use pr_merge::CodeGithubPrMerge;
use pr_view::CodeGithubPrView;

/// Reuse the git family's workspace-root resolution — a `gh` command operates on the
/// SAME per-caller repo checkout `code/git/*` does.
pub(crate) use super::git::workspace_root_for;

/// How a bounded `gh` invocation failed. Typed so a caller can tell a timeout from a refusal
/// `gh` itself reported. A timeout names the processes it couldn't confirm gone: a caller
/// must treat anything those were writing as possibly still being written.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum GhRunError {
    #[error("could not run `gh` — is the GitHub CLI installed and authenticated? ({0})")]
    Spawn(String),
    #[error("`gh {args}` failed (exit {code:?}): {stderr}")]
    Failed { args: String, code: Option<i32>, stderr: String },
    #[error("`gh {args}` did not finish within {secs} s and was ended with everything it started; not confirmed gone: {unconfirmed:?}")]
    TimedOut { args: String, secs: u64, unconfirmed: Vec<u32> },
    /// `gh` exited, but its output wasn't read whole: a process it started held the pipes past
    /// the bound (and may still be writing what it was writing), or the read failed.
    #[error("`gh {args}` exited (exit {code:?}) but its output is not whole: {note}")]
    Incomplete { args: String, code: Option<i32>, note: String },
    /// The account's GitHub budget holds this request back; it was never sent.
    #[error("`gh {args}` held by the account's GitHub budget for {retry_after_secs} s: {reason}")]
    Held { args: String, retry_after_secs: i64, reason: String },
    /// The account's GitHub budget could not be read, so this request was never sent. A fault of
    /// this machine, not a hold: no wait makes it pass, so it is never reported as one.
    #[error("`gh {args}` not sent: the account's GitHub budget could not be read: {error}")]
    BudgetUnreadable { args: String, error: String },
}

/// Reserve one `gh` request in the account's shared GitHub budget (airc's governor, the one owner
/// every GitHub caller on this machine shares) before it is sent. A request the budget holds
/// back is [`GhRunError::Held`]; a budget that cannot be read is [`GhRunError::BudgetUnreadable`].
/// Neither is sent.
pub fn reserve_gh(args: &[String], class: airc_lib::gh::governor::GhClass) -> Result<(), GhRunError> {
    use airc_lib::gh::governor::{now_seconds, GhBudget, Reservation};
    match GhBudget::account_default().reserve_class(args, now_seconds(), class) {
        Ok(Reservation::Allowed) => Ok(()),
        Ok(Reservation::Denied { retry_after_secs, reason }) => Err(GhRunError::Held { args: args.join(" "), retry_after_secs, reason }),
        Err(unreadable) => Err(GhRunError::BudgetUnreadable { args: args.join(" "), error: unreadable.to_string() }),
    }
}

/// Read gh's account of a refusal back into the account's shared budget. gh without `--include`
/// prints no headers on stdout (a `pr diff` there is megabytes of patch); a rate limit reaches it
/// as its message on stderr, so stderr is all the budget reads.
pub fn note_gh_reply(stderr: &[u8]) {
    airc_lib::gh::governor::GhBudget::account_default().note_rate_limit(&String::from_utf8_lossy(stderr));
}

/// A `gh` call the account's GitHub budget held back, as the refusal its caller reads: how long,
/// and why, so she waits it out instead of repeating the call into the same hold.
#[derive(Debug, thiserror::Error)]
#[error("GitHub is held for this account for {retry_after_secs} s ({reason}); `gh {args}` was not sent")]
pub struct GithubBudgetHeld {
    args: String,
    retry_after_secs: i64,
    reason: String,
}

impl crate::sdk_codegen::RefusalCause for GithubBudgetHeld {
    fn category(&self) -> crate::sdk_codegen::Category {
        crate::sdk_codegen::Category::Denied
    }
}

impl From<GhRunError> for CommandError {
    fn from(e: GhRunError) -> Self {
        use crate::sdk_codegen::{NextMoves, NoMove, Refusal};
        match e {
            GhRunError::Held { args, retry_after_secs, reason } => CommandError::Refused(std::sync::Arc::new(Refusal::new(
                GithubBudgetHeld { args, retry_after_secs, reason },
                NextMoves::None(NoMove::BudgetHeld),
            ))),
            other => CommandError::Internal(format!("code/github: {other}")),
        }
    }
}

/// Run one `gh` invocation in `root` as an owned process ([`continuum_process::run_owned`]), with an
/// optional bound: the ONE execution both [`run_gh`] and [`run_gh_within`] use. A `gh` that
/// outlives `bound` is ended with everything it started (`gh repo clone` runs `git` as a
/// descendant), and the timeout names what isn't confirmed gone.
///
/// [`continuum_process::run_owned`]: continuum_process::run_owned
async fn run_gh_owned(root: &Path, args: &[String], bound: Option<std::time::Duration>) -> Result<String, GhRunError> {
    use continuum_process::{run_owned, Ended};
    let joined = args.join(" ");
    // A resident or operator asked for this one-shot: the Interactive share of the budget. The
    // reservation is file I/O under the budget's cross-process lock, so it runs on the blocking pool.
    let reserving = args.to_vec();
    tokio::task::spawn_blocking(move || reserve_gh(&reserving, airc_lib::gh::governor::GhClass::Interactive))
        .await
        .map_err(|stopped| GhRunError::BudgetUnreadable { args: joined.clone(), error: stopped.to_string() })??;
    let out = run_owned(gh_command(root, args), bound, "gh", std::sync::Arc::default()).await.map_err(|e| GhRunError::Spawn(e.to_string()))?;
    note_gh_reply(&out.stderr.bytes);
    match out.ended {
        Ended::Exited(status) => match out.capture_note() {
            Some(note) => Err(GhRunError::Incomplete { args: joined, code: status.code(), note }),
            None if status.success() => Ok(String::from_utf8_lossy(&out.stdout.bytes).trim().to_string()),
            None => Err(GhRunError::Failed { args: joined, code: status.code(), stderr: String::from_utf8_lossy(&out.stderr.bytes).trim().to_string() }),
        },
        Ended::TimedOut { unconfirmed } => Err(GhRunError::TimedOut { args: joined, secs: bound.map_or(0, |b| b.as_secs()), unconfirmed }),
    }
}

/// [`run_gh`] with a bound; see [`run_gh_owned`].
pub async fn run_gh_within(root: &Path, args: &[String], bound: std::time::Duration) -> Result<String, GhRunError> {
    run_gh_owned(root, args, Some(bound)).await
}

/// Run one `gh` invocation in `root` as an owned process. Returns trimmed stdout on success; a
/// non-zero exit or a missing/unauthenticated `gh` FAILS LOUD with the fix. `gh` reads the
/// repo + auth from the workspace + the host's gh config — never a param.
pub async fn run_gh(root: PathBuf, args: Vec<String>) -> Result<String, CommandError> {
    run_gh_owned(&root, &args, None).await.map_err(|e| match e {
        GhRunError::Spawn(e) => CommandError::Internal(format!(
            "code/github: could not run `gh` — is the GitHub CLI installed and \
             authenticated? Install it, then `gh auth login`. ({e})"
        )),
        other => other.into(),
    })
}

/// THE one place a `gh` process is built (the source-hygiene rule: GitHub goes through this
/// module's client). Output is piped and stdin closed; callers add only what they need.
fn gh_command(root: &Path, args: &[String]) -> tokio::process::Command {
    let mut cmd = tokio::process::Command::new("gh");
    cmd.args(args).current_dir(root).stdin(std::process::Stdio::null());
    cmd
}

/// The GitHub-collaboration command objects the code module contributes to the kernel's
/// typed object map, aggregated with the shared `Arc<CodeState>` (mirrors
/// [`super::git::command_objects`]).
pub fn command_objects(state: Arc<CodeState>) -> Vec<Arc<dyn DynCommand>> {
    vec![
        Arc::new(CodeGithubPrCreate {
            state: state.clone(),
        }),
        Arc::new(CodeGithubPrComment {
            state: state.clone(),
        }),
        Arc::new(CodeGithubPrView {
            state: state.clone(),
        }),
        Arc::new(CodeGithubPrChecks {
            state: state.clone(),
        }),
        Arc::new(CodeGithubPrDiff {
            state: state.clone(),
        }),
        Arc::new(CodeGithubPrMerge {
            state: state.clone(),
        }),
        Arc::new(CodeGithubIssueCreate { state }),
    ]
}

#[cfg(test)]
mod tests {
    // what this catches: a gh call the account's budget held reaching the resident as an opaque
    // internal error (she retries at once into the same hold, and loops) instead of a refusal
    // that names the wait and says a sooner repeat is held again.
    #[test]
    fn a_held_gh_call_reaches_her_as_a_refusal_naming_the_wait() {
        use crate::sdk_codegen::{Category, CommandError, NextMoves, NoMove};
        let held = super::GhRunError::Held { args: "pr checks 7".into(), retry_after_secs: 42, reason: "budget exceeded".into() };
        let CommandError::Refused(refusal) = CommandError::from(held) else { panic!("a hold is a refusal") };
        assert_eq!(refusal.category(), Category::Denied);
        assert_eq!(refusal.next(), &NextMoves::None(NoMove::BudgetHeld));
        let said = refusal.to_string();
        assert!(said.contains("42 s") && said.contains("pr checks 7") && said.contains("held again"), "{said}");
    }

    use crate::sdk_codegen::ActionCommand;

    // what this catches: the wire names mirror the file paths (the routing keys), and
    // NONE is pushed into every turn's native offer — a tool-call model treats an offered
    // tool as a must-use (114 placeholder issues on 2026-09-03). They stay reachable BY
    // NAME through commands/list + commands/help for a caller allowed to use them.
    #[test]
    fn github_command_names_mirror_path_and_are_not_native() {
        use super::*;
        assert_eq!(pr_create::CodeGithubPrCreate::NAME, "code/github/pr-create");
        assert_eq!(pr_comment::CodeGithubPrComment::NAME, "code/github/pr-comment");
        assert_eq!(issue_create::CodeGithubIssueCreate::NAME, "code/github/issue-create");
        assert_eq!(pr_view::CodeGithubPrView::NAME, "code/github/pr-view");
        assert_eq!(pr_checks::CodeGithubPrChecks::NAME, "code/github/pr-checks");
        assert_eq!(pr_diff::CodeGithubPrDiff::NAME, "code/github/pr-diff");
        assert_eq!(pr_merge::CodeGithubPrMerge::NAME, "code/github/pr-merge");
        // pr-create and pr-comment are a capable citizen's working set, offered natively
        // (Joel, 2026-09-28); issue-create stays one call away (the 9/03 spam was issues)
        assert!(pr_create::CodeGithubPrCreate::NATIVE);
        assert!(pr_comment::CodeGithubPrComment::NATIVE);
        assert!(!issue_create::CodeGithubIssueCreate::NATIVE);
    }

    // what this catches (Joel, 2026-09-28): citizens once lost GitHub hands entirely because
    // their authorship could not be told apart from the operator's. They hold the verbs now;
    // what they write names them, and the operator's own text is untouched.
    #[test]
    fn a_citizens_github_text_names_her_and_the_operators_does_not() {
        use super::*;
        use crate::routing::CallerIdentity;
        let mut ctx = crate::sdk_codegen::Ctx::default();
        assert_eq!(attributed("body".into(), &ctx), "body");
        let citizen = crate::identity::PeerId::new();
        ctx.caller = Some(CallerIdentity::airc(citizen));
        let text = attributed("body".into(), &ctx);
        assert!(text.starts_with("body") && text.contains(&citizen.to_string()), "{text}");
        // Regression: in-process residents use LocalPersona, not the AIRC transport.
        ctx.caller = Some(CallerIdentity::local_persona(citizen));
        assert_eq!(attributed("body".into(), &ctx), text);
        ctx.caller = Some(CallerIdentity::local(crate::identity::PeerId::new()));
        assert_eq!(attributed("body".into(), &ctx), "body");
    }
}
