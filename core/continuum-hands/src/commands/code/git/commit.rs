//! `code/git/commit` — commit staged changes in the caller's workspace. When nothing is
//! staged, it refuses with a typed answer instead of git's bare "no changes added to commit":
//! which branch, where its tip stands (the commit she will recognize as her own work), whether
//! origin already has that tip, and what here is hers but not yet staged — a submodule whose
//! contents moved apart from their pin is named apart, because that work lives inside it, not on
//! this branch. Each refusal carries the call that makes progress: stage these files, or read
//! where her work actually landed.

use std::path::Path;
use std::sync::Arc;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::add::{CodeGitAdd, GitAddParams};
use super::log::{CodeGitLog, GitLogParams};
use super::workspace_root_for;
use crate::code::git_actor::GitActor;
use crate::code::git_bridge;
use crate::modules::code::CodeState;
use crate::sdk_codegen::{Category, CommandError, NextCall, NextMoves, Refusal, RefusalCause, VerbRef};

const GIT_ADD: VerbRef<CodeGitAdd> = VerbRef::in_hands();
const GIT_LOG: VerbRef<CodeGitLog> = VerbRef::in_hands();

#[derive(Debug, Clone, Default, Serialize, Deserialize, TS, JsonSchema)]
#[ts(
    export,
    export_to = "../../../protocol/typescript/code/GitCommitParams.ts"
)]
pub struct GitCommitParams {
    /// The commit message.
    pub message: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(
    export,
    export_to = "../../../protocol/typescript/code/GitCommitResult.ts"
)]
pub struct GitCommitResult {
    /// The full SHA of the new commit.
    pub hash: String,
}

crate::action_command! {
    /// Commit the staged changes (`git commit -m`). Returns the new commit's full
    /// SHA. Stage files with `code/git/add` first. When nothing is staged, refuses
    /// typed and names where her work actually lives.
    pub struct CodeGitCommit { state: Arc<CodeState> }
    name: "code/git/commit",
    access: AiSafe,
    native: true,
    aliases: &["git_commit"],
    params: GitCommitParams,
    output: GitCommitResult,
    run(this, ctx, p) => {
        if p.message.trim().is_empty() {
            return Err(CommandError::Invalid("'message' is required and may not be blank".into()));
        }
        // Hers, author and committer: the acting peer, resolved before her workspace is touched.
        let actor = crate::modules::code_commands::engine_err::acting_git_actor(&this.state, ctx)?;
        let root = workspace_root_for(&this.state, ctx).await?;
        commit(&root, &actor, &p.message).await
    }
}

/// Where this branch's tip stands against its upstream, if any — the answer to "is my work lost?"
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// The branch's upstream ref ends at its tip: the remote already has her newest commit.
    HasHead,
    /// An upstream ref exists but does not end here — this branch is off it (ahead, behind, or both).
    NotHere,
    /// No upstream ref for this branch: no remote holds it yet.
    None,
}

/// A submodule whose contents differ from what this branch records: named apart because its work
/// lives inside it, not on this branch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubmoduleWork {
    /// Its path in her workspace.
    pub path: String,
    /// The commit its checkout ends at (when populated).
    pub at: Option<String>,
    /// The commit this branch's index records for it (its pin).
    pub records: Option<String>,
}

/// Where this branch ends: a commit she will recognize as her own work, or no commits at all yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Tip {
    /// A commit the branch ends at — its full sha and subject from one git call.
    Commit { sha: String, subject: String },
    /// An unborn branch: this repository has no commits yet.
    Unborn,
}

impl Tip {
    /// The sha it ends at; None while nothing is born on the branch.
    fn sha(&self) -> Option<&str> {
        match self {
            Self::Commit { sha, .. } => Some(sha),
            Self::Unborn => None,
        }
    }
}

impl SubmoduleWork {
    /// How far its checkout stands from this branch's pin when both sides are known; None means
    /// nothing to name apart — not populated yet, or already at its pin.
    fn lag(&self) -> Option<(&str, &str)> {
        self.at.as_deref().zip(self.records.as_deref()).filter(|(at, records)| *at != *records)
    }
}

/// A sha for showing: its first seven characters, or the whole thing when shorter — a hex sha never ends mid-character at byte 7.
fn short(sha: &str) -> &str {
    sha.get(..7).unwrap_or(sha) // unwrap_or: only non-hex input could split a character here; keeps the whole tip in that case
}

/// What an empty `git commit` would refuse to make, read machine-format from this branch — every
/// fact the answer names, none inferred from git's prose.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NothingToCommit {
    /// Her branch.
    pub branch: String,
    /// Where the branch ends — her newest commit, or nothing yet on an unborn branch.
    pub tip: Tip,
    /// Where the tip stands against its upstream, if any.
    pub origin: Origin,
    /// Her tracked files changed here but not staged.
    pub unstaged: Vec<String>,
    /// New files here that were never added.
    pub untracked: Vec<String>,
    /// Submodules whose contents moved apart from their pin — not her work on this branch.
    pub submodules: Vec<SubmoduleWork>,
}

impl std::fmt::Display for NothingToCommit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.unstaged.is_empty() && self.untracked.is_empty() {
            write!(f, "nothing to commit on branch {}", self.branch)?;
        } else {
            let mut parts = Vec::new();
            if !self.unstaged.is_empty() {
                parts.push(format!("changed: {}", self.unstaged.join(", ")));
            }
            if !self.untracked.is_empty() {
                parts.push(format!("new: {}", self.untracked.join(", ")));
            }
            write!(f, "nothing staged on branch {} — {}", self.branch, parts.join("; "))?;
        }

        match &self.tip {
            Tip::Commit { sha, subject } => write!(f, " — its tip is {} '{}'", short(sha), subject)?,
            Tip::Unborn => write!(f, " — this repository has no commits yet")?,
        }

        if self.tip.sha().is_some() {
            let clause = match &self.origin {
                Origin::HasHead => "; origin already has it",
                Origin::NotHere => "; this branch does not end at its upstream",
                Origin::None => "; no remote has this branch yet",
            };
            write!(f, "{clause}")?;
        }

        if !self.submodules.is_empty() {
            let named = self
                .submodules
                .iter()
                .map(|sub| sub.lag().map_or_else(
                    || sub.path.clone(),
                    |(at, records)| format!("{} (at {}, records {})", sub.path, short(at), short(records)),
                ))
                .collect::<Vec<_>>()
                .join(", ");
            let noun = if self.submodules.len() == 1 {
                "is a submodule whose changes live inside it — that work is not on this branch"
            } else {
                "are submodules whose changes live inside them — that work is not on this branch"
            };
            write!(f, "; {named} {noun}")?;
        }

        Ok(())
    }
}

impl std::error::Error for NothingToCommit {}

impl RefusalCause for NothingToCommit {
    fn category(&self) -> Category {
        // A decoded call that failed a precondition of the domain: nothing here to commit.
        Category::Invalid
    }
}

/// The facts an empty `git commit` needs, read machine-format from this branch; None when
/// something IS staged (or unmerged), so the real commit runs and tells its own truth.
async fn nothing_staged(root: &Path) -> Result<Option<NothingToCommit>, CommandError> {
    let porcelain = git_bridge::run_git(root, &["status", "--porcelain=v1"]).await.map_err(CommandError::Internal)?;

    // A line whose index position is not ' ' means something is staged (or unmerged): commit runs.
    let mut changed = Vec::new();
    let mut untracked = Vec::new();
    for line in porcelain.lines() {
        // Porcelain v1: the index status, the work-tree status, a space, then the path.
        let mut chars = line.chars();
        let (Some(index), Some(tree), Some(' ')) = (chars.next(), chars.next(), chars.next()) else {
            return Ok(None); // unparseable rather than empty: let git itself answer
        };
        match (index, tree) {
            ('?', '?') => untracked.push(chars.as_str().to_string()), // an untracked line: not staged
            _ if index == ' ' => changed.push(chars.as_str().to_string()),
            _ => return Ok(None), // something is staged or unmerged: the real commit runs and tells its own truth
        }
    }

    // Which of her changed paths are submodules (index mode 160000): named apart, not hers here.
    let mut unstaged = Vec::new();
    let mut submodules = Vec::new();
    if !changed.is_empty() {
        let staged = git_bridge::run_git(root, &["ls-files", "--stage"]).await.map_err(CommandError::Internal)?;
        // "<mode> <sha> <stage>\t<path>" per entry.
        let mut index = std::collections::HashMap::new();
        for line in staged.lines() {
            let Some((meta, path)) = line.split_once('\t') else { continue };
            let fields: Vec<&str> = meta.split_whitespace().collect();
            if fields.len() >= 2 {
                index.insert(path.to_string(), (fields[0].to_string(), fields[1].to_string()));
            }
        }
        for path in changed {
            match index.get(&path).filter(|(mode, _)| mode.as_str() == "160000") {
                Some((_, records)) => {
                    let at = git_bridge::run_git(&root.join(&path), &["rev-parse", "HEAD"])
                        .await
                        .ok()
                        .map(|h| h.trim().to_string());
                    submodules.push(SubmoduleWork { path, at, records: Some(records.clone()) });
                }
                None => unstaged.push(path), // a file of her own (or something git will name)
            }
        }
    }

    let branch = git_bridge::run_git(root, &["rev-parse", "--abbrev-ref", "HEAD"]).await.map_err(CommandError::Internal)?;
    // The tip and its subject in one call: "%H %s" — the sha never holds a space.
    let tip = match git_bridge::run_git(root, &["log", "-1", "--format=%H %s"]).await {
        Ok(out) => out
            .lines()
            .next()
            .and_then(|line| line.split_once(' '))
            .map_or(Tip::Unborn, |(sha, subj)| Tip::Commit { sha: sha.to_string(), subject: subj.to_string() }),
        Err(_) => Tip::Unborn, // no commits yet: an unborn branch
    };
    let upstream = git_bridge::run_git(root, &["rev-parse", "--verify", "-q", "@{u}"])
        .await
        .ok()
        .map(|s| s.trim().to_string());
    let origin = match (tip.sha(), upstream.as_deref()) {
        (Some(head), Some(upstream)) if head == upstream => Origin::HasHead,
        (Some(_), Some(_)) => Origin::NotHere,
        _ => Origin::None,
    };

    Ok(Some(NothingToCommit {
        branch: branch.trim().to_string(),
        tip,
        origin,
        unstaged,
        untracked,
        submodules,
    }))
}

/// The commit this branch's staged work makes now, by `actor` — or the typed answer when there is
/// nothing to stage.
pub async fn commit(root: &Path, actor: &GitActor, message: &str) -> Result<GitCommitResult, CommandError> {
    if let Some(facts) = nothing_staged(root).await? {
        return Err(refused(facts));
    }
    let hash = git_bridge::git_commit(root, actor, message).await.map_err(CommandError::Internal)?;
    Ok(GitCommitResult { hash })
}

/// `facts` as the refusal she reads, with the call that makes progress: stage her files when some
/// are named, or read where her work landed when nothing here is hers.
fn refused(facts: NothingToCommit) -> CommandError {
    let next = if facts.unstaged.is_empty() && facts.untracked.is_empty() {
        NextCall::new(GIT_LOG, &GitLogParams { limit: None }, "this branch's recent commits — confirm where your work landed").map(NextMoves::call)
    } else {
        let paths = facts.unstaged.iter().chain(facts.untracked.iter()).cloned().collect::<Vec<_>>();
        NextCall::new(GIT_ADD, &GitAddParams { paths }, "stage these; then commit again").map(NextMoves::call)
    };
    match next {
        Ok(next) => Refusal::new(facts, next).into(),
        Err(unwritable) => CommandError::Internal(unwritable.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sdk_codegen::{ActionCommand, Ctx};

    async fn git(root: &Path, args: &[&str]) -> String {
        git_bridge::run_git_as(root, &tester(), args).await.unwrap_or_else(|e| panic!("git {args:?}: {e}")) // unwrap_or_else: a fixture failure is the test's own fault — panic with what git said
    }

    fn tester() -> GitActor {
        GitActor::citizen(uuid::Uuid::from_u128(0xa115), Some("Aris"))
    }

    // what this catches: the card's own acceptance — commit twice; the second answer names the
    // first commit (its sha AND subject, so she recognizes it) instead of an internal error. A
    // refused empty commit must be a typed Refused with her next move, never Internal.
    #[tokio::test]
    async fn an_empty_commit_names_where_her_work_lives() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        git(root, &["init", "-q", "-b", "main"]).await;
        std::fs::write(root.join("f.txt"), "one\n").expect("seed");
        git(root, &["add", "f.txt"]).await;

        let GitCommitResult { hash } = commit(root, &tester(), "first fix").await.expect("commits the staged file");
        // Her second attempt has nothing to stage: refused typed — and it names her first commit.
        let CommandError::Refused(refusal) = commit(root, &tester(), "again?").await.unwrap_err() else { panic!("an empty commit is a typed refusal, not an internal error") };
        let shown = refusal.to_string();
        assert!(shown.contains("nothing to commit on branch main"), "{shown}");
        assert_eq!(git(root, &["rev-parse", "HEAD"]).await.trim(), hash, "no new commit was made");
        assert!(shown.contains(&hash[..7]), "names her commit by sha: {shown}");
        assert!(shown.contains("first fix"), "names it by subject so she recognizes it as hers: {shown}");
    }

    // what this catches: work that IS here but was never staged must be named (changed and new,
    // apart) with a next move that stages exactly those paths — not a bare failure to guess at.
    #[tokio::test]
    async fn an_empty_commit_with_unstaged_work_names_it_and_suggests_staging() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        git(root, &["init", "-q", "-b", "main"]).await;
        std::fs::write(root.join("f.txt"), "one\n").expect("seed");
        git(root, &["add", "f.txt"]).await;
        commit(root, &tester(), "base").await.expect("commits the base");

        // Her edits: one tracked change left unstaged, one new file never added.
        std::fs::write(root.join("f.txt"), "two\n").expect("edit");
        std::fs::write(root.join("notes.md"), "note\n").expect("new file");

        let CommandError::Refused(refusal) = commit(root, &tester(), "wip?").await.unwrap_err() else { panic!("nothing staged: a typed refusal") };
        let shown = refusal.to_string();
        assert!(shown.contains("nothing staged on branch main"), "{shown}");
        assert!(shown.contains("f.txt") && shown.contains("notes.md"), "names her files: {shown}");

        // The next move stages exactly her files — nothing else, and it decodes into code/git/add's own params.
        let first = refusal.next().calls().next().expect("a next call");
        assert_eq!(first.verb().canonical(), "code/git/add", "{shown}");
        let add = serde_json::from_value::<GitAddParams>(serde_json::Value::Object(first.args().clone()))
            .expect("the offered next call decodes into its own params");
        assert_eq!(add.paths, vec!["f.txt".to_string(), "notes.md".to_string()], "changed first, then new — what the answer named");
    }

    // what this catches: a submodule that only moved apart from its pin is NOT her work on this
    // branch — it is named apart (at / records), and no staging call offers it to her.
    #[tokio::test]
    async fn a_submodule_lagging_its_pin_is_named_apart_as_not_hers() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        git(root, &["init", "-q", "-b", "main"]).await;
        std::fs::write(root.join("f.txt"), "one\n").expect("seed");
        git(root, &["add", "f.txt"]).await;
        commit(root, &tester(), "base").await.expect("commits the base");

        // A nested repository pinned in her index, then moved on: its work is inside it.
        let sub = root.join("sub");
        std::fs::create_dir(&sub).expect("dir");
        git(&sub, &["init", "-q"]).await;
        std::fs::write(sub.join("s.txt"), "one\n").expect("seed sub");
        git(&sub, &["add", "s.txt"]).await;
        git(&sub, &["commit", "-q", "-m", "sub one"]).await;
        git(root, &["add", "sub"]).await; // records the pin (an embedded-repo warning on stderr is fine)
        commit(root, &tester(), "pin sub").await.expect("commits the pin");

        std::fs::write(sub.join("s.txt"), "two\n").expect("move sub on");
        git(&sub, &["add", "s.txt"]).await;
        git(&sub, &["commit", "-q", "-m", "sub two"]).await; // now ahead of its pin

        let CommandError::Refused(refusal) = commit(root, &tester(), "what?").await.unwrap_err() else { panic!("nothing of hers staged: a typed refusal") };
        let shown = refusal.to_string();
        assert!(shown.contains("nothing to commit on branch main"), "the submodule is not her work here: {shown}");
        assert!(shown.contains("sub (at ") && shown.contains(", records "), "names it with what its checkout holds and what the branch records: {shown}");

        // Nothing of hers to stage: the next move reads where her work landed, not an add.
        let first = refusal.next().calls().next().expect("a next call");
        assert_eq!(first.verb().canonical(), "code/git/log", "{shown}");
    }

    // what this catches: the pre-check over-firing — when something IS staged, commit still runs
    // and makes her commit; the refusal path must never swallow a real one.
    #[tokio::test]
    async fn a_staged_commit_still_commits() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        git(root, &["init", "-q", "-b", "main"]).await;
        std::fs::write(root.join("f.txt"), "one\n").expect("seed");
        git(root, &["add", "f.txt"]).await; // staged: the pre-check must let this through

        let GitCommitResult { hash } = commit(root, &tester(), "the real one").await.expect("staged work commits");
        assert_eq!(git(root, &["rev-parse", "HEAD"]).await.trim(), hash);
    }

    // what this catches: a blank/whitespace commit message is REJECTED with a typed
    // Invalid error BEFORE any git call — never shell out `git commit -m ""`, never
    // silently default the message. Fail-loud, the commands-don't-swallow-errors
    // contract for a persona's git hands.
    #[tokio::test]
    async fn blank_commit_message_is_rejected() {
        // The guard rejects before any engine/workspace resolution, so empty
        // engine maps are enough — we never touch them.
        let state = Arc::new(CodeState::new(
            Arc::new(dashmap::DashMap::new()),
            Arc::new(dashmap::DashMap::new()),
            tokio::runtime::Handle::current(),
            Arc::new(crate::test_acting::TestActing),
        ));
        let cmd = CodeGitCommit { state };
        let err = cmd
            .run(
                &Ctx::default(),
                GitCommitParams {
                    message: "  ".into(),
                },
            )
            .await
            .unwrap_err();
        assert!(matches!(err, CommandError::Invalid(_)));
    }
}
