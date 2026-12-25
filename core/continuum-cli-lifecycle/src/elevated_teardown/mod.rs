//! The teardown DECISION, separated from the OS that carries it out.
//!
//! Ending a core this caller has no handle on is two problems: deciding WHICH process
//! may be ended and in WHAT ORDER, and actually ending it. The second needs Windows.
//! The first is arithmetic over strings, and it is where every defect has been — a
//! recycled pid, a plan swapped in `%TEMP%`, a drain that ran before the capability was
//! held. Those live here so they can be exercised on every machine, in seconds.
//!
//! Measured 2026-09-22 on the Windows node: `OpenProcess(25040, TERMINATE)` returned
//! NULL with Win32 error 5, and so did the same call asking only for
//! `QUERY_LIMITED_INFORMATION`. The core runs under the supervisor's S4U principal; the
//! CLI does not. There is no permission to grant to the caller, so the process can only
//! be ended by a principal that holds the privilege — borrowed through the installer's
//! existing consent boundary, with the plan's SHA-256 carried on the RunAs argv because
//! a same-user process can rewrite a file in `%TEMP%` between the write and the consent
//! but not the argv of a process already spawned (#4232).
//!
//! WHY A PID IS NOT THE PLAN. A pid is reusable. The plan names the pid AND the
//! installation directory, and the consented child proves — through the one handle it
//! will terminate with — that the process is a core of ours living there.
//!
//! There is no `stop --escalate` for an operator to discover. The product contract is
//! that the same command works every time (`continuum install`), and a repair verb
//! would be a second thing to know about on the node whose operator does not know it
//! exists.


use std::path::Path;

use continuum_host::teardown::TeardownError;

// ---------------------------------------------------------------------------
// Types and pure decision logic — shared across all platforms
// ---------------------------------------------------------------------------

pub use continuum_host::teardown::TeardownPlan;

/// `stop`'s options.
///
/// Plain `stop` is unchanged and is the whole user-facing surface. `--elevated --plan
/// --plan-sha` IS the consented child of an escalation and does nothing else — it is
/// not a verb anyone types, it is how this binary re-enters itself through
/// `Start-Process -Verb RunAs`, the same three-flag shape `install --supervisor` uses.
///
/// There is deliberately NO `--escalate` for an operator to find: the user-facing
/// contract is one command, `continuum install`, which reaches this boundary itself
/// when it has to. A separate repair verb would be a
/// second thing to know about, and the node that needs it is the one whose operator
/// does not know it exists.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct StopOptions {
    /// `--engine`: stop the engine too. By default a stop ends the core only: the engine is its
    /// own resource, and its loaded weights and every mind's KV stay up for the next core to
    /// adopt (`start` and `reboot` adopt it), so a stop, build and start costs no model reload
    /// and nobody's KV (Joel, 2026-10-29: "The engine is supposed to stay up"). `--engine` is
    /// for when its memory is wanted back.
    pub engine: bool,
    pub elevated: bool,
    pub plan: Option<String>,
    pub plan_sha: Option<String>,
}

impl StopOptions {
    pub fn parse(args: impl Iterator<Item = String>) -> Result<Self, String> {
        let mut options = Self::default();
        let mut args = args.peekable();
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--engine" => options.engine = true,
                "--elevated" => options.elevated = true,
                "--plan" => options.plan = args.next(),
                "--plan-sha" => options.plan_sha = args.next(),
                other => return Err(format!("stop: unknown option {other}")),
            }
        }
        // The three go together or none do: a child without its digest could act on any
        // file in %TEMP%, and a digest without a child is a flag with nothing to bind.
        if options.elevated != options.plan.is_some()
            || options.elevated != options.plan_sha.is_some()
        {
            return Err(
                "stop: --elevated, --plan and --plan-sha go together (the consented child ends \
                 exactly one process, bound by its digest)"
                    .to_string(),
            );
        }
        if options.engine && options.elevated {
            return Err("stop: --engine is an operator's stop; the consented child ends exactly one process".to_string());
        }
        Ok(options)
    }
}

/// The receipt the elevated child leaves beside the plan. The parent reads THIS, never
/// the child's stdout — an elevated child's stdout is a window that closes.
pub fn digest(bytes: &[u8]) -> String {
    crate::supervisor_install::plan_digest(bytes)
}

/// The plan the consent was given for, or a refusal.
///
/// Pure, so the one gate between "a file in `%TEMP%`" and "an elevated terminate" is
/// pinned by a test on every platform, not only where it runs.
pub fn bind_plan_bytes(
    bytes: &[u8],
    plan_sha: &str,
    shown_as: &Path,
) -> Result<TeardownPlan, String> {
    let actual = digest(bytes);
    if !actual.eq_ignore_ascii_case(plan_sha) {
        return Err(format!(
            "the teardown plan at {} is not the one the consent was given for \
             (sha {} on argv, {actual} on disk) — refusing to terminate anything",
            shown_as.display(),
            plan_sha.get(..12).unwrap_or(plan_sha) // unwrap_or: a short digest is still a digest; showing all of it beats hiding it
        ));
    }
    serde_json::from_slice(bytes).map_err(|e| format!("the plan is not a TeardownPlan: {e}"))
}

/// Is the process this handle names one of OUR cores?
///
/// WHY THIS IS NOT AN EXPECTED-IMAGE EQUALITY.   The unelevated half cannot open the process — that is the
/// whole reason it is escalating — so any image it puts in the plan is a GUESS, taken
/// from the `ContinuumCore` descriptor's `artifact` field. On the node this rail exists
/// for, that guess is wrong in a specific and predictable way: the descriptor names
/// `service-b/core.exe` (the new 108b slot) while pid 25040 is executing the RENAMED
/// predecessor. Gating on equality with a guess does not fail closed, it fails ALWAYS,
/// and precisely on the broken state we are trying to repair.
///
/// So the plan carries what the planner can actually know — the installation directory,
/// a stable fact from the same descriptor — and the child proves, through the handle it
/// will terminate with, that the running image is a core of ours living there. A pid
/// recycled into `notepad.exe` fails the directory; a pid recycled into `llama-server`
/// (which DOES live in that directory) fails the name. The exact image and its digest
/// are then reported in the receipt, so what was killed is recorded rather than assumed.
/// For the A/B service layout, either direct service slot under the same `bin`
/// is accepted: registration may already name the next release. Other layouts
/// remain restricted to the exact directory in the plan.
///
/// Pure over what was OBSERVED, so the rule is testable without a process to kill.
/// Paths compare the way Windows means them — case-insensitively, and `/` spelled `\`
/// is the same separator — because the scheduler and `QueryFullProcessImageName`
/// disagree about spelling far more often than they disagree about the file.
pub fn target_is_our_core(plan: &TeardownPlan, observed_image: &str) -> Result<(), String> {
    let norm = |s: &str| s.replace('/', "\\").trim_matches('"').to_ascii_lowercase();
    let root = norm(&plan.install_dir);
    let root = root.trim_end_matches('\\').to_string();
    let image = norm(observed_image);
    let image_dir = image.rsplit_once('\\').map(|(dir, _)| dir);
    // Registration selects the next slot before the previous core exits. Bind
    // consent to this installation's two known service slots, never arbitrary
    // siblings or descendants. The elevated caller still observes and terminates
    // through the same held process handle.
    let other_slot = root.rsplit_once('\\').and_then(|(bin, slot)| {
        if bin.rsplit('\\').next() != Some("bin") {
            return None;
        }
        match slot {
            "service-a" => Some(format!("{bin}\\service-b")),
            "service-b" => Some(format!("{bin}\\service-a")),
            _ => None,
        }
    });
    let in_other_slot = other_slot
        .as_deref()
        .is_some_and(|slot| image_dir == Some(slot));
    if image_dir != Some(root.as_str()) && !in_other_slot {
        return Err(format!(
            "pid {} is running {observed_image}, which is not under the installation \
             directory {} the consent named — the pid was recycled; refusing to terminate it",
            plan.pid, plan.install_dir
        ));
    }
    let name = image.rsplit('\\').next().unwrap_or(&image); // unwrap_or: rsplit always yields once, so this is the no-separator case — the whole string IS the name
    if !CORE_IMAGE_NAMES.contains(&name) {
        return Err(format!(
            "pid {} is running {observed_image}, which is in the installation directory but \
             is not a core image ({}) — refusing to terminate it",
            plan.pid,
            CORE_IMAGE_NAMES.join(", ")
        ));
    }
    Ok(())
}

/// The file names a continuum core can legitimately be executing from. `.prev.exe` is
/// here deliberately: a core that outlived its own deploy is running from the parking
/// space, and that is the single most likely state at the moment this rail is used.
const CORE_IMAGE_NAMES: &[&str] = &[
    "core.exe",
    "core.prev.exe",
    "continuum-core-server.exe",
    "continuum-core-server.prev.exe",
];

/// A teardown capability that has been TAKEN and is being HELD — defined beside the OS handle that
/// implements it (continuum-host::teardown: Windows holds a real TERMINATE handle across the drain,
/// Unix refuses at take) and re-exported here because this crate's sequence is written against it.
/// The dependency direction decides the home: continuum-cli-lifecycle sits UNDER continuum-host, so
/// the trait lives where its implementors do (card db28fd39 review).
pub use continuum_host::teardown::HeldCapability;

/// The teardown sequence, generic over the capability so the order is testable without
/// an OS to kill a process on.
///
/// EVERY STEP BEFORE `drain` MUST BE ABLE TO FAIL WITH NOTHING DRAINED. That is the
/// whole contract — a declined or failed consent must not strand a drained core — and it
/// is why `drain` is the fourth argument and not the second.
pub async fn teardown_sequence<C, T, F, Fut>(
    plan: &TeardownPlan,
    take: T,
    drain: F,
) -> Result<(String, String), String>
where
    C: HeldCapability,
    T: FnOnce(i32) -> Result<C, String>,
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = String>,
{
    // THE CAPABILITY COMES FIRST, and everything after it is read THROUGH it. Taking it
    // kills nothing; what it buys is that the pid stops being a name two different
    // processes could answer to between the check and the act.
    let held = take(plan.pid)?;
    let image = held.image()?;
    target_is_our_core(plan, &image)?;
    // Only now, with the capability in hand and the target proven, may anything be
    // drained. A failure above this line leaves a serving core serving.
    let graceful = drain().await;
    held.spend()?;
    Ok((image, graceful))
}


// ---------------------------------------------------------------------------
// Cross-platform dispatch — delegated to continuum_host::teardown, which uses
// cfg_attr at module-load time (not inline #[cfg]) so no function body here
// contains OS branches. The platform-specific logic lives in continuum-host's
// unix.rs / windows.rs adapters.
// ---------------------------------------------------------------------------

/// Request elevated teardown for process `pid`. On Windows this escalates via the host's
/// internal powershell runner (windows.rs); on Unix it returns NoConsentBoundary.
async fn request_elevated_teardown_impl(
    pid: i32,
    install_dir: &str,
) -> Result<(), TeardownError> {
    continuum_host::teardown::request_elevated(pid, install_dir).await
}

pub async fn request_elevated_teardown(
    pid: i32,
    install_dir: &str,
) -> Result<(), TeardownError> {
    request_elevated_teardown_impl(pid, install_dir).await
}


/// The elevated child orchestrates drain + terminate for its one target.
///
/// `drain` is INJECTED rather than called from here. The drain speaks the core socket and
/// lives in the bin root; reaching up for it made this the only module in the tree with a
/// dependency on its parent — the other five modules in this tree have zero. Taking it as an
/// argument keeps the leaf a leaf — and makes the ORDER testable, because a fake drain can
/// record that it ran after the handle was taken and before it was spent, which a direct
/// call never could.
pub async fn teardown_elevated<F, Fut>(
    plan_path: &Path,
    plan_sha: &str,
    drain: F,
) -> Result<(), TeardownError>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = String>,
{
    let receipt = continuum_host::teardown::receipt_path(plan_path);
    // The order is teardown_sequence's and ONLY teardown_sequence's: read the plan bytes, bind them
    // to the digest on argv, take the capability and hold it, observe THROUGH it, drain, spend —
    // the same functions the tests below pin, so production cannot drift from them. (The hand copy
    // this replaced had already drifted: a &plan_sha[..12] that panicked in the elevated child on a
    // digest shorter than 12 bytes, where bind_plan_bytes carries plan_sha.get(..12).) Every failure
    // before the drain leaves nothing drained; the receipt is the child's account to its parent.
    let result = async {
        // A typed failure, not text formatted at the site: PlanUnreadable carries the path and the
        // OS cause, and From<TeardownError> for String renders its Display words for the receipt.
        let bytes = std::fs::read(plan_path)
            .map_err(|cause| TeardownError::PlanUnreadable { path: plan_path.to_path_buf(), cause })?;
        let plan = bind_plan_bytes(&bytes, plan_sha, plan_path)?;
        let (image, graceful) =
            teardown_sequence(&plan, continuum_host::teardown::HeldTerminate::take, drain).await?;
        // The digest is RECORDED, not compared: nobody could have known it in advance (see
        // `target_is_our_core`), but the receipt should say exactly what was ended.
        let sha = std::fs::read(Path::new(&image))
            .map(|b| digest(&b))
            .unwrap_or_else(|e| format!("unreadable ({e})")); // unwrap_or_else: an unreadable image must not block a teardown that is otherwise proven
        Ok::<String, String>(format!(
            "elevated teardown: drained ({graceful}) and terminated pid {} running {image} (sha256 {sha})",
            plan.pid
        ))
    }
    .await;
    let text = match &result {
        Ok(line) => line.clone(),
        Err(why) => format!("elevated teardown failed: {why}"),
    };
    let _ = std::fs::write(&receipt, text); // the parent prints it — and elevation_outcome prints a refusal's receipt too
    // The receipt line's channel is the file on disk (the parent prints it); this side answers only done or refused.
    result.map(|_| ()).map_err(|why| TeardownError::StageFailed {
        stage: "elevated teardown",
        cause: std::io::Error::new(std::io::ErrorKind::Other, why),
    })
}
// ---------------------------------------------------------------------------
// Tests — all pure or using mock implementations, safe on every platform
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    // The consent-judgment types the refusal tests below consume alone: imported here so a lib
    // build never sees them unused.
    use continuum_host::teardown::{elevation_outcome, ConsentOutcome};

    fn plan() -> TeardownPlan {
        TeardownPlan {
            pid: 25040,
            install_dir: "C:\\Users\\a\\.continuum\\bin".to_string(),
        }
    }

    // what this catches: a consented child that is not bound to a plan. --elevated
    // without --plan-sha would terminate whatever the file in %TEMP% currently names,
    // which is the entire attack the digest exists to close.
    #[test]
    fn the_consented_child_cannot_be_invoked_unbound() {
        let parse = |a: &[&str]| StopOptions::parse(a.iter().map(|s| s.to_string()));
        assert_eq!(parse(&[]).expect("plain stop"), StopOptions::default());

        let unbound = parse(&["--elevated", "--plan", "p.json"])
            .expect_err("a child without its digest must be refused");
        assert!(unbound.contains("go together"), "{unbound}");
        let stray = parse(&["--plan-sha", "abc"])
            .expect_err("a digest with no child is a flag bound to nothing");
        assert!(stray.contains("go together"), "{stray}");
        let unknown = parse(&["--escalate"]).expect_err(
            "there is no operator-facing escalate verb — `continuum install` is the one command",
        );
        assert!(unknown.contains("unknown option"), "{unknown}");

        // what this catches: a plain stop taking the engine down. The engine stays unless asked.
        assert!(!parse(&[]).expect("a plain stop").engine, "a plain stop keeps the engine");
        let all = parse(&["--engine"]).expect("an operator's stop that ends the engine too");
        assert!(all.engine && !all.elevated);
        assert!(parse(&["--engine", "--elevated", "--plan", "p.json", "--plan-sha", "abc"]).is_err());

        let child = parse(&["--elevated", "--plan", "p.json", "--plan-sha", "abc"])
            .expect("the bound child parses");
        assert_eq!(child.plan.as_deref(), Some("p.json"));
        assert_eq!(child.plan_sha.as_deref(), Some("abc"));
    }

    // what this catches (#4232, carried to this module): a plan read
    // from %TEMP% that is not the plan the human approved. Any same-user process can
    // rewrite that file between the write and the consent; it cannot rewrite the argv
    // of a process already spawned. Without the digest gate, the consent for "terminate
    // the core" registers as consent for "terminate whatever this file now names".
    #[test]
    fn only_the_bytes_the_consent_was_given_for_can_be_acted_on() {
        let bytes = serde_json::to_vec_pretty(&plan()).expect("a plan serializes");
        let sha = digest(&bytes);
        let bound = bind_plan_bytes(&bytes, &sha, Path::new("plan.json"))
            .expect("the planned bytes bind to their own digest");
        assert_eq!(bound, plan());

        let mut swapped = plan();
        swapped.pid = 4;
        let swapped_bytes = serde_json::to_vec_pretty(&swapped).expect("a plan serializes");
        let refused = bind_plan_bytes(&swapped_bytes, &sha, Path::new("plan.json"))
            .expect_err("a rewritten plan must not bind to the approved digest");
        assert!(
            refused.contains("refusing to terminate anything"),
            "the refusal must say nothing was killed: {refused}"
        );
    }

    // what this catches: splitting the drain and the terminate across the consent
    // boundary, which strands a drained core when the consent is declined. Every
    // check the child makes before the drain — the plan digest, and the identity of the
    // process behind the handle — must be able to fail with NOTHING drained, which is
    // only true while they are refusals rather than partial work. This pins that each
    // returns an error naming what it refused, so a reordering that drains first would
    // have to delete an assertion rather than merely pass.
    #[test]
    fn every_pre_capability_check_refuses_instead_of_half_acting() {
        let p = plan();
        let bytes = serde_json::to_vec_pretty(&p).expect("a plan serializes");
        for (what, refusal) in [
            (
                "plan digest",
                bind_plan_bytes(&bytes, &"0".repeat(64), Path::new("plan.json")).unwrap_err(),
            ),
            (
                "outside the installation",
                target_is_our_core(&p, "C:\\Windows\\System32\\notepad.exe").unwrap_err(),
            ),
            (
                "inside but not a core",
                target_is_our_core(&p, "C:\\Users\\a\\.continuum\\bin\\llama-server.exe")
                    .unwrap_err(),
            ),
        ] {
            assert!(
                refusal.to_lowercase().contains("refusing"),
                "the {what} check must REFUSE, so nothing has been drained when it fires: {refusal}"
            );
        }
    }

    // what this catches: an elevated terminate on a RECYCLED pid. The number alone is not
    // identity — between writing the plan and the human answering the prompt, the core
    // can exit and the OS can hand 25040 to anything. Two ways that goes wrong and both
    // are refused: something else entirely, and something that merely LIVES in our
    // installation directory (llama-server does, and killing it would take the lane).
    #[test]
    fn a_recycled_pid_is_refused_rather_than_terminated() {
        let p = plan();
        let elsewhere = "C:\\Windows\\System32\\notepad.exe";
        let refused = target_is_our_core(&p, elsewhere)
            .expect_err("a process outside the installation must be refused");
        assert!(
            refused.contains("recycled"),
            "the reason must name reuse: {refused}"
        );
        assert!(
            refused.contains(elsewhere),
            "the refusal names what is there: {refused}"
        );

        let neighbour = "C:\\Users\\a\\.continuum\\bin\\llama-server.exe";
        let sibling = target_is_our_core(&p, neighbour)
            .expect_err("our own engine is not our core; terminating it would take the lane");
        assert!(sibling.contains("not a core image"), "{sibling}");

        // A path that merely STARTS with the directory's characters is not inside it.
        let lookalike = "C:\\Users\\a\\.continuum\\bin-evil\\core.exe";
        assert!(
            target_is_our_core(&p, lookalike).is_err(),
            "a sibling directory sharing a prefix is not the installation directory"
        );
    }

    // what this catches, and it is the case that made this gate an installation-directory
    // proof instead of an expected-image equality: the descriptor
    // names the NEW slot while the surviving core still executes the RENAMED predecessor.
    // An equality check against the planner's guess would refuse here — failing not
    // closed but ALWAYS, and exactly on the broken state this rail exists to repair.
    #[test]
    fn a_core_running_from_the_renamed_predecessor_is_still_our_core() {
        let p = plan();
        target_is_our_core(&p, "C:\\Users\\a\\.continuum\\bin\\core.prev.exe")
            .expect("a core that outlived its own deploy runs from the parking space");
        target_is_our_core(&p, "C:\\Users\\a\\.continuum\\bin\\core.exe")
            .expect("and the ordinary case still passes");
    }

    // Regression: registration points at the next slot while the previous core
    // still serves. Consent must accept that core, but no unrelated sibling.
    #[test]
    fn registered_and_running_service_slots_can_differ() {
        for (registered, running) in [("service-a", "service-b"), ("service-b", "service-a")] {
            let mut p = plan();
            p.install_dir = format!("C:\\Users\\a\\.continuum\\bin\\{registered}");
            let bin = "C:\\Users\\a\\.continuum\\bin";
            target_is_our_core(&p, &format!("{bin}\\{running}\\continuum-core-server.exe"))
                .expect("previous slot in the same installation");
            for rejected in [
                "continuum-core-server.exe".to_string(),
                format!("{bin}\\service-c\\continuum-core-server.exe"),
                format!("{bin}\\{running}\\nested\\continuum-core-server.exe"),
                format!("{bin}\\{running}\\llama-server.exe"),
                format!("C:\\Users\\other\\.continuum\\bin\\{running}\\continuum-core-server.exe"),
            ] {
                assert!(target_is_our_core(&p, &rejected).is_err(), "{rejected}");
            }
        }
        let mut p = plan();
        p.install_dir = "C:\\unrelated\\service-a".to_string();
        assert!(target_is_our_core(&p, "C:\\unrelated\\service-b\\core.exe").is_err());
    }

    // A capability whose every act is RECORDED, so the sequence can be asserted rather
    // than described. `spend` consumes it, which is the type system carrying the
    // once-only property the real handle has.
    #[derive(Default)]
    struct Recorder {
        log: std::rc::Rc<std::cell::RefCell<Vec<&'static str>>>,
        image: String,
    }

    impl HeldCapability for Recorder {
        fn image(&self) -> Result<String, String> {
            self.log.borrow_mut().push("image");
            Ok(self.image.clone())
        }
        fn spend(self) -> Result<(), String> {
            self.log.borrow_mut().push("spend");
            Ok(())
        }
    }

    // what this catches: ORCHESTRATION, not helpers. The contract is that NOTHING IS DRAINED until the
    // capability is in hand and the target is proven — a declined consent, a token
    // without the privilege, or a recycled pid must each leave a serving core serving.
    // Until the drain was injected this could only be asserted in a comment; now a fake
    // capability records the order and the assertion is the order itself.
    #[tokio::test]
    async fn nothing_is_drained_before_the_capability_is_held_and_the_target_proven() {
        let p = plan();
        let log = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));

        // The happy path: take, observe THROUGH what was taken, drain, spend.
        let l = log.clone();
        let taken = l.clone();
        // Built BEFORE the closure: the sequence borrows the plan, so the closure must
        // not also reach into it.
        let ours = format!("{}\\core.exe", p.install_dir);
        let (image, graceful) = teardown_sequence(
            &p,
            move |_pid| {
                taken.borrow_mut().push("take");
                Ok(Recorder {
                    log: taken.clone(),
                    image: ours.clone(),
                })
            },
            || {
                l.borrow_mut().push("drain");
                async { "durable".to_string() }
            },
        )
        .await
        .expect("a held capability on a proven target completes");
        assert_eq!(
            log.borrow().as_slice(),
            &["take", "image", "drain", "spend"],
            "the drain runs AFTER the capability is held and the target proven, and the \
             capability is spent only after the drain"
        );
        assert!(image.ends_with("core.exe"));
        assert_eq!(graceful, "durable");

        // A capability that cannot be TAKEN: nothing observed, nothing drained. This is
        // the declined-consent and no-privilege case, and it is the one that would
        // strand a drained core if the order were wrong.
        let log = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let l = log.clone();
        let refused = teardown_sequence::<Recorder, _, _, _>(
            &p,
            |_pid| Err("OpenProcess denied".to_string()),
            || {
                l.borrow_mut().push("drain");
                async { String::new() }
            },
        )
        .await
        .expect_err("no capability must abort before anything is drained");
        assert!(refused.contains("OpenProcess denied"), "{refused}");
        assert!(log.borrow().is_empty(), "NOTHING ran: {:?}", log.borrow());

        // A RECYCLED pid: the capability was taken, but what it names is not our core.
        // The target check sits before the drain precisely so this leaves the world alone.
        let log = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let l = log.clone();
        let taken = l.clone();
        let wrong = teardown_sequence(
            &p,
            move |_pid| {
                taken.borrow_mut().push("take");
                Ok(Recorder {
                    log: taken.clone(),
                    image: "C:\\Windows\\System32\\notepad.exe".to_string(),
                })
            },
            || {
                l.borrow_mut().push("drain");
                async { String::new() }
            },
        )
        .await
        .expect_err("a recycled pid must abort before anything is drained");
        assert!(wrong.contains("recycled"), "{wrong}");
        assert_eq!(
            log.borrow().as_slice(),
            &["take", "image"],
            "it looked, it refused, and it neither drained nor spent: {:?}",
            log.borrow()
        );
    }

    // what this catches (measured on the Windows node 2026-09-22): the core is ALREADY
    // DRAINED — ingress closed at 21:33:09, gate deliberately not reopening — and the
    // teardown runs against it anyway. The sequence must still terminate, and the
    // receipt must carry the drain's own words VERBATIM rather than flattening them,
    // because "drained (nothing to drain)" and "drained (Durable)" are the difference
    // between a core that saved just now and one that saved forty minutes ago.
    #[tokio::test]
    async fn an_already_drained_core_is_still_terminated_and_the_receipt_says_so() {
        let p = plan();
        let log = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let l = log.clone();
        let taken = l.clone();
        let ours = format!("{}\\core.exe", p.install_dir);
        let (image, graceful) = teardown_sequence(
            &p,
            move |_pid| {
                taken.borrow_mut().push("take");
                Ok(Recorder {
                    log: taken.clone(),
                    image: ours.clone(),
                })
            },
            || {
                l.borrow_mut().push("drain");
                // What an already-drained core answers: nothing left to do.
                async { "NothingRunning".to_string() }
            },
        )
        .await
        .expect("an already-drained core is still a core that has to go");

        assert_eq!(
            log.borrow().as_slice(),
            &["take", "image", "drain", "spend"],
            "the order does not change because the drain was a no-op: {:?}",
            log.borrow()
        );
        assert_eq!(
            graceful, "NothingRunning",
            "the drain's own answer is carried through, not normalised into success"
        );
        assert!(image.ends_with("core.exe"));
    }

    // refuse every legitimate teardown on some machines and none of the dangerous ones.
    #[test]
    fn windows_path_spelling_is_not_a_different_target() {
        let p = plan();
        target_is_our_core(&p, "c:/Users/a/.continuum/BIN/CONTINUUM-CORE-SERVER.EXE")
            .expect("case and separator spelling name the same place on Windows");
    }

    // what this catches: a consent refusal that says nothing was touched must be
    // distinguished from one where something ran and may have half-finished. The
    // operator declining RunAs is the common case, and it has to say "nothing was
    // drained" verbatim so nobody panics about data loss.
    #[test]
    fn a_refused_consent_says_nothing_was_touched_and_a_silent_failure_does_not() {
        // Canceled by user: nothing touched at all — the fact AND its words are checked, because
        // "nothing was drained" verbatim is what keeps an operator from panicking about data loss.
        let result = elevation_outcome(25040, Err(ConsentOutcome::DeclinedByUser(1)), "")
            .expect_err("a canceled consent must be a TeardownError::ConsentRefused");
        match &result {
            TeardownError::ConsentRefused(pid, ConsentOutcome::DeclinedByUser(_)) => assert_eq!(*pid, 25040),
            other => panic!("expected ConsentRefused(DeclinedByUser), got {:?}", other),
        }
        assert!(
            result.to_string().to_lowercase().contains("nothing was drained"),
            "the refusal must say nothing was touched: {result}"
        );

        // Canceled by user with a receipt present: the fact is unchanged — a child's receipt is printed
        // where the failure happens; it never rides inside a typed variant.
        let result = elevation_outcome(25040, Err(ConsentOutcome::DeclinedByUser(1)), "elevated teardown: drained (durable) and terminated pid 25040")
            .expect_err("a canceled consent with receipt is still ConsentRefused");
        assert!(matches!(result, TeardownError::ConsentRefused(_, ConsentOutcome::DeclinedByUser(_))));

        // Not canceled — powershell exited non-zero for another reason. The fact names the exit code;
        // its words were printed at the seam that saw them.
        let result = elevation_outcome(25040, Err(ConsentOutcome::ExitedNonZero(1)), "elevated teardown: drained (durable) and terminated pid 25040")
            .expect_err("a non-cancel failure is still ConsentRefused");
        match &result {
            TeardownError::ConsentRefused(_, ConsentOutcome::ExitedNonZero(code)) => assert_eq!(*code, 1),
            other => panic!("expected ConsentRefused(ExitedNonZero), got {:?}", other),
        }
        assert!(
            result.to_string().to_lowercase().contains("did not complete"),
            "non-cancel must name partial failure: {result}"
        );

        // The consent prompt never answered.
        let result = elevation_outcome(25040, Err(ConsentOutcome::TimedOut), "")
            .expect_err("a silent consent is a refusal");
        assert!(matches!(result, TeardownError::ConsentRefused(_, ConsentOutcome::TimedOut)));

        // Successful consent (Ok): nothing to report.
        elevation_outcome(25040, Ok("exit code 0".to_string()), "")
            .expect("a successful consent is always Ok");
    }
}
