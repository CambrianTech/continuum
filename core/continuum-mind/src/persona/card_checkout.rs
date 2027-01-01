//! Where a card's work lives on this node, what staging it came to ([`Staging`]), and the gate
//! that stages a held card's checkout again on her turn ([`stage_held_checkout`]): the read side
//! of card staging, which a mind asks on every turn she holds a card. The staging verbs
//! themselves (a clone, a branch cut) belong to `work::card_staging`, a layer above this one,
//! which is installed at boot ([`install_card_stager`]); the mind never names that layer.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;

use uuid::Uuid;

/// Stage a claimed card's work into a resident's workspace (`home`, resident, card).
pub type CardStager =
    fn(PathBuf, Uuid, airc_lib::WorkCard) -> Pin<Box<dyn Future<Output = Staging> + Send>>;

/// What staging a card's work produced for the mind who holds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Staging {
    /// Not a recipe card — nothing to stage,
    /// her hands stay where they are.
    Ordinary,
    /// The card's work is ready in her workspace at `path` (workspace-relative
    /// coordinates are what the card body already speaks). `arrival` is what arriving there
    /// changed that she must be told ([`ArrivalOutcome::notice`]); `None` when nothing did.
    ///
    /// [`ArrivalOutcome::notice`]: crate::persona::workspace_transfer::ArrivalOutcome::notice
    Ready { path: PathBuf, arrival: Option<crate::persona::workspace_transfer::ArrivalOutcome> },
    /// A recipe card whose staging failed at `stage` — the claim stands, the failure
    /// is reported, and no scored solve fires on an unstaged workspace.
    Failed { stage: &'static str, error: String },
}

impl Staging {
    /// What she does about a workspace that could not be staged: one wording for the claim's
    /// receipt and for her turn.
    pub fn recovery() -> &'static str {
        "Your claim is held, but its workspace is unavailable. Report this substrate fault; after it is repaired, call work/claim on this card again to retry provisioning. Do not use code/shell to create or bind the missing workspace."
    }

    /// What a turn says to her about a staging it ran, by what the turn then BOUND (`bound`: its hands
    /// reached the card's checkout); `None` when nothing changed for her. A claim returns these facts
    /// in its receipt (`work::ClaimWorkspace`); a turn has no receipt, so before this a checkout
    /// staged again under her arrived without its arrival notice, and a failed one left the turn
    /// with no hands on the card and only a probe (card 7aea2a6d). Where she stands is never said
    /// from the staging alone: a failed staging over a checkout the turn still bound changed
    /// nothing she acts on (Codex on #6699).
    pub fn said(&self, bound: bool) -> Option<Said> {
        match self {
            Staging::Ordinary => None,
            Staging::Ready { arrival, .. } => arrival.as_ref().and_then(|arrival| arrival.notice()).map(Said::Arrived),
            Staging::Failed { .. } if bound => None,
            Staging::Failed { stage, error } => Some(Said::Unusable(format!(
                "[workspace] The checkout of your held card could not be staged on this node ({stage}: {error}), \
                 and this turn has no hands on the card: code tools refuse on it, so nothing you write lands in \
                 the card or in your home workspace. {}",
                Self::recovery()
            ))),
        }
    }
}

/// What a turn tells her about a staging it ran ([`Staging::said`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Said {
    /// The staging failed and the turn has no hands on the card. True of THAT turn only: it is
    /// pinned for it alone, and a later turn that binds says nothing of it.
    Unusable(String),
    /// The checkout arrived changed (her branch put back, commits set aside): an event, named by its branch.
    Arrived(String),
}

static STAGER: parking_lot::RwLock<Option<CardStager>> = parking_lot::RwLock::new(None);

/// Install the one card stager. A second install replaces the first.
pub fn install_card_stager(stager: CardStager) {
    *STAGER.write() = Some(stager);
}

/// Where a claimed card's checkout ALREADY IS, staging nothing.
///
/// The read-only counterpart to `modules::card_staging::stage_for_card`, and the ONE place that answers
/// "where does this card's work live" so a caller cannot answer it differently
/// ([[the-compression-principle]]). A benchmark card resolves through its title
/// recipe's staged instance; every other card is airc's per-card worktree, which
/// [`airc_lib::work_worktree::worktree_path_for`] derives purely from the card id —
/// its own doc calls this "the lookup `card_staging` needs to root a citizen's
/// hands at a repo card".
///
/// **Why a read-only resolver has to exist separately:** `stage_for_card` is the
/// CLAIM-time path (`modules::card_staging`) and may clone a repo and cut a branch. `root_at_held_card` runs
/// on EVERY turn a citizen holds a card, so it must re-derive what staging already
/// produced rather than perform staging on a turn's hot path. Same answer, no work.
///
/// `None` means this node has no checkout for the card — not that the card is
/// untethered. The caller decides what to say about that; it is never silently a
/// reason to act somewhere else.
pub fn checkout_path_for(peer: &Uuid, card: &airc_lib::WorkCard) -> Option<PathBuf> {
    // A benchmark REVIEW card's work is in the OWNER's checkout (the fix under review
    // lives there), so the reviewer's hands stand in it. One rule for every turn (card
    // fc9e9fd7: the held-work turn kept its own copy of this resolver).
    if let Some(instance) = crate::recipe::bench_title::parse_review_title(&card.title) {
        let copies = crate::persona::staged_workspace::owners_of(&instance);
        if let Some(copy) = copies
            .iter()
            .find(|c| c.has_work)
            .or_else(|| copies.first())
        {
            return Some(copy.path.clone());
        }
    }
    if let Some((bench, _)) = crate::recipe::bench_title::parse_card_title(&card.title) {
        let spec = crate::recipe::benchmark_catalog::known_benchmarks()
            .iter()
            .find(|s| s.name == bench)?;
        return if spec.swe_dataset().is_some() {
            crate::persona::staged_workspace::workspace_for_held_cards(
                peer,
                std::iter::once(card.title.as_str()),
            )
        } else {
            let root = gym_workspace(&crate::paths::continuum_home().ok()?, *peer);
            root.is_dir().then_some(root)
        };
    }
    per_card_worktree(card.card_id.as_uuid())
}

/// The per-card worktree from a claim record's card id ALONE — the same answer as
/// [`checkout_path_for`]'s non-benchmark branch, for callers holding only an id (a held-claim
/// read at boot, before any board fetch; card a83f3ad1). A benchmark card resolves `None`
/// here rather than guess its title's instance: it has no per-card worktree to vouch from,
/// and guessing one would be inventing evidence.
pub(crate) fn per_card_worktree(card_id: Uuid) -> Option<PathBuf> {
    airc_lib::work_worktree::worktree_path_for(airc_work::WorkCardId::from_uuid(card_id))
        .filter(|p| checkout_present(p))
}

/// A clone directory is not a checkout until Git has populated its index.
/// This cheap read-side check keeps interrupted clones out of Hands; the staging
/// owner performs authoritative Git/evidence validation before repairing them.
fn checkout_present(path: &Path) -> bool {
    let git = path.join(".git");
    if git.is_file() {
        return true; // linked checkouts retain their existing migration path
    }
    git.join("index").is_file()
        && std::fs::read_to_string(git.join("HEAD"))
            .is_ok_and(|head| !head.trim().is_empty() && head.trim() != "ref: refs/heads/.invalid")
}

/// Stage a held card's checkout again before her turn roots in it, and say what that came to.
/// Three trees go to the stager: one that is MISSING (retired under disk pressure, or never
/// staged on this node: she held the card before she came here), a linked worktree that can
/// migrate to a card clone, and a clone with no creation anchor. `None` means nothing was tried
/// this turn; `Some` is the stager's own answer, which the turn tells her ([`Staging::said`]).
///
/// Gated so a tree that cannot migrate is not restaged on every turn (Fable on #5132: each
/// try is a GitHub fetch, a submodule pass and a branch arrival). A linked worktree is tried
/// only when the local checks the migration itself needs already pass (clean, on a branch,
/// nothing unpushed; local git only, no network), and any tree at most once per carry interval
/// per (resident, card): the carry is what pushes her commits, so that is when an unpushed tree
/// can become migratable.
pub async fn stage_held_checkout(peer: Uuid, card: &airc_lib::WorkCard) -> Option<Staging> {
    static TRIED: std::sync::LazyLock<dashmap::DashMap<(Uuid, Uuid), std::time::Instant>> =
        std::sync::LazyLock::new(dashmap::DashMap::new);
    if crate::recipe::bench_title::parse_card_title(&card.title).is_some()
        || crate::recipe::bench_title::parse_review_title(&card.title).is_some()
    {
        return None;
    }
    let existing = airc_lib::work_worktree::worktree_path_for(card.card_id)?;
    if airc_lib::work_worktree::is_linked_worktree(&existing) {
        use crate::persona::workspace_transfer::{current_branch, has_unpushed_work, is_dirty};
        if !matches!(is_dirty(&existing).await, Ok(false))
            || current_branch(&existing).await.is_none()
            || has_unpushed_work(&existing).await
        {
            return None;
        }
    } else if checkout_present(&existing) && creation_anchor(&existing).await.is_some() {
        // An anchored checkout is never restaged on a turn, even one whose HEAD left its anchor:
        // putting it back strands what it holds, and only claim and submit can tell her that
        // (card f76005e8). An anchorless one goes to the stager.
        return None;
    }
    let key = (peer, card.card_id.as_uuid());
    if TRIED
        .get(&key)
        .is_some_and(|at| at.elapsed() < crate::persona::card_carry::CARRY_SWEEP)
    {
        return None;
    }
    TRIED.insert(key, std::time::Instant::now());
    // No staging layer in this process (a test, a tool): nothing can restage.
    let stage = (*STAGER.read())?;
    match crate::paths::continuum_home() {
        Ok(home) => Some(stage(home, peer, card.clone()).await), // cold: one card per staging, once per carry interval
        // Told like any other failed staging (`persona.work.staging_told` carries it).
        Err(error) => Some(Staging::Failed { stage: "home", error: error.to_string() }), // cold: a refusal's own text
    }
}

/// A card checkout off its creation anchor (`refs/worktree/airc-creation-base`): it has none (made
/// before airc recorded one), or its HEAD no longer descends from it (an earlier arrival adopted a
/// branch that predates the allocation). Either way `work/submit` cannot derive a base, so only the
/// stager may decide what becomes of it: airc re-allocates an anchorless clone holding nothing
/// unpublished and refuses one that does (airc #1668), and arrival puts an anchored one back on its
/// anchor, keeping what it had under a stranded ref. Handing it back as-is kept Kimi on a clone that
/// could never submit (the Windows node, 2026-11-08). A checkout whose HEAD descends from its anchor
/// is reused as before, including one from before airc wrote the full allocation record.
pub async fn off_creation_anchor(checkout: &Path) -> bool {
    let Some(anchor) = creation_anchor(checkout).await else {
        return true;
    };
    crate::code::git_bridge::run_git(checkout, &["merge-base", "--is-ancestor", &anchor, "HEAD"]).await.is_err()
}

/// The checkout's creation anchor, when airc recorded one.
async fn creation_anchor(checkout: &Path) -> Option<String> {
    crate::code::git_bridge::run_git(checkout, &["rev-parse", "--verify", "-q", airc_lib::work_worktree::CREATION_BASE_REF])
        .await
        .ok()
        .map(|anchor| anchor.trim().to_string())
}

/// The gym artifact root, shared by claim staging, hands binding and grading.
pub fn gym_workspace(home: &Path, peer: Uuid) -> PathBuf {
    crate::identity::citizen_peer_dir(home, crate::identity::PeerId::from_uuid(peer))
        .join("workspace")
}

#[cfg(test)]
mod tests {
    use super::{checkout_present, off_creation_anchor, Said, Staging};
    use crate::persona::workspace_transfer::ArrivalOutcome;

    // what this catches (card 7aea2a6d): a checkout staged again on her turn dropped what the
    // stager said, so a failed staging left her hands at home with no word (only a probe), and an
    // arrival that moved her branch back to its base was never told; a routine arrival says nothing.
    #[test]
    fn a_staging_on_her_turn_tells_her_what_failed_or_moved_and_nothing_when_routine() {
        let failed = Staging::Failed { stage: "clone", error: "remote unreachable".to_owned() };
        let Some(Said::Unusable(told)) = failed.said(false) else { panic!("a failed staging that left the turn no hands says nothing") };
        assert!(told.contains("clone: remote unreachable"), "{told}");
        assert!(told.contains("code tools refuse"), "{told}");
        assert!(told.ends_with(Staging::recovery()), "{told}");
        // Codex on #6699: where she stands comes from what the turn bound, never from the staging alone
        assert_eq!(failed.said(true), None, "a failed staging over a checkout the turn still bound changed nothing for her");

        let path = std::path::PathBuf::from("card");
        let branch = || "card/abc".to_owned();
        let routine = Staging::Ready {
            path: path.clone(),
            arrival: Some(ArrivalOutcome::Current { branch: branch(), sha: "1a2b".to_owned() }),
        };
        assert_eq!(routine.said(true), None);
        assert_eq!(Staging::Ready { path: path.clone(), arrival: None }.said(true), None);
        assert_eq!(Staging::Ordinary.said(false), None);

        let moved = ArrivalOutcome::Realigned {
            branch: branch(),
            anchor: "9f8e".to_owned(),
            stranded: "refs/stranded/x".to_owned(),
            own_commits: 2,
        };
        let told = Staging::Ready { path, arrival: Some(moved.clone()) }.said(true);
        assert_eq!(told, moved.notice().map(Said::Arrived));
        assert!(matches!(told, Some(Said::Arrived(told)) if told.contains("refs/stranded/x")));
    }

    // what this catches (card 7f824214, Codex on #5873): a held turn and a submit handed an
    // existing checkout back as-is, so a clone with no creation anchor never reached airc's
    // re-allocation; and the opposite slip (#5873 CI): a checkout with its anchor but no full
    // allocation record (made before airc wrote one, possibly holding her work) sent to the stager.
    #[tokio::test]
    async fn only_a_checkout_off_its_creation_anchor_goes_to_the_stager() -> Result<(), Box<dyn std::error::Error>> {
        let root = tempfile::tempdir()?;
        let git = |args: &[&str]| -> Result<String, Box<dyn std::error::Error>> {
            let output = airc_core::process::background("git").current_dir(root.path()).args(args).output()?;
            assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
            Ok(String::from_utf8(output.stdout)?.trim().to_string())
        };
        git(&["init", "--quiet"])?;
        git(&["-c", "user.name=t", "-c", "user.email=t@t.invalid", "commit", "--quiet", "--allow-empty", "-m", "base"])?;
        let base = git(&["rev-parse", "HEAD"])?;
        assert!(off_creation_anchor(root.path()).await, "a clone made before the anchor existed");
        git(&["update-ref", airc_lib::work_worktree::CREATION_BASE_REF, &base])?;
        assert!(!off_creation_anchor(root.path()).await, "an anchor without the allocation record is still anchored");
        // HEAD moved onto a line that does not contain the anchor (an adopted stale branch).
        git(&["checkout", "--quiet", "--orphan", "stale"])?;
        git(&["-c", "user.name=t", "-c", "user.email=t@t.invalid", "commit", "--quiet", "--allow-empty", "-m", "stale"])?;
        assert!(off_creation_anchor(root.path()).await, "HEAD no longer descends from its anchor");
        git(&["update-ref", "-d", airc_lib::work_worktree::CREATION_BASE_REF])?;
        assert!(off_creation_anchor(root.path()).await, "the anchor gone");
        Ok(())
    }

    #[test]
    fn interrupted_clone_is_not_a_hands_workspace() -> Result<(), Box<dyn std::error::Error>> {
        let root = tempfile::tempdir()?;
        let git = root.path().join(".git");
        std::fs::create_dir(&git)?;
        std::fs::write(git.join("HEAD"), "ref: refs/heads/.invalid\n")?;
        assert!(!checkout_present(root.path()));
        // A clone completed without checkout still has no working index.
        std::fs::write(git.join("HEAD"), "ref: refs/heads/main\n")?;
        assert!(!checkout_present(root.path()));
        Ok(())
    }

    #[test]
    fn real_checkout_and_dirty_work_remain_available() -> Result<(), Box<dyn std::error::Error>> {
        let root = tempfile::tempdir()?;
        let run = |args: &[&str]| -> Result<(), Box<dyn std::error::Error>> {
            let output = airc_core::process::background("git")
                .current_dir(root.path())
                .args(args)
                .output()?;
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            Ok(())
        };
        run(&["init", "--quiet"])?;
        std::fs::write(root.path().join("work"), "original")?;
        run(&["add", "work"])?;
        run(&[
            "-c",
            "user.name=test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "--quiet",
            "-m",
            "base",
        ])?;
        assert!(checkout_present(root.path()));
        std::fs::write(root.path().join("work"), "unfinished")?;
        assert!(checkout_present(root.path()));
        assert_eq!(
            std::fs::read_to_string(root.path().join("work"))?,
            "unfinished"
        );
        Ok(())
    }
}
