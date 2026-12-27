#![cfg(test)]
use super::*;

// what this catches (M5, 2026-09-26): the start/reboot receipt promised "the web build
// lands in the background" on eight consecutive supervised deploys while no dist was
// configured and none was being built. An unconfigured desktop must be NAMED, with the
// verb that fixes it; the promise is reserved for a configured dist that is still in flight.
#[test]
fn the_desktop_receipt_never_promises_a_build_the_launch_path_is_not_making() {
    let up = super::desktop_receipt(true, false, 8975, None);
    assert!(up.contains("http://127.0.0.1:8975/"), "{up}");
    let in_flight = super::desktop_receipt(false, true, 8975, None);
    assert!(in_flight.contains("lands in the background"), "{in_flight}");
    let unconfigured = super::desktop_receipt(false, false, 8975, None);
    assert!(unconfigured.contains("not configured") && unconfigured.contains("CONTINUUM_UI_DIST"), "{unconfigured}");
    assert!(!unconfigured.contains("lands in the background"), "no promise without a dist: {unconfigured}");
}

// what this catches (2026-09-22, Astra's Windows node): a drain that runs even
// though the teardown after it will be refused. `system/shutdown.rs` deliberately
// leaves the process alive for the CLI to end, and `OpenProcess(25040, TERMINATE)`
// returned NULL/error 5 there — so draining first left a drained core still
// answering ping, with no way to end it. The rule must refuse BEFORE the drain and
// must say that nothing was touched, because an operator who reads "refused" after
// a drain has a different machine in front of them than one who reads it before.
#[test]
fn a_drain_is_refused_when_the_teardown_after_it_would_be() {
    use super::may_begin_shutdown;
    assert!(may_begin_shutdown(Ok(())).is_ok(), "authority present: the stop proceeds");
    let refused = may_begin_shutdown(Err("OpenProcess denied".to_string()))
        .expect_err("no teardown authority must refuse the drain");
    assert!(refused.contains("OpenProcess denied"), "the OS's reason is carried: {refused}");
    assert!(
        refused.contains("No state was touched"),
        "the refusal must say the drain did NOT run: {refused}"
    );
}

// what this catches: a capability probe that refuses on a pid that is merely GONE.
// The pidfile routinely names a core that already exited; if absence read as "no
// authority", every ordinary stop would refuse before doing anything. Only an
// actual permission denial may refuse.
#[cfg(unix)]
#[test]
fn a_pid_that_no_longer_exists_is_not_a_permission_refusal() {
    use super::teardown_authority;
    assert!(
        teardown_authority(std::process::id() as i32).is_ok(),
        "a process this caller owns is tearable down"
    );
    // Max pid + 1 on every supported unix: nothing can be running there.
    assert!(
        teardown_authority(i32::MAX).is_ok(),
        "already gone is nothing to tear down, never a refusal"
    );
}

// what this catches (Astra's review of e275378a2, 2026-09-22): tests that exercise
// helpers instead of the orchestration — "a removed preflight call still passes all
// three". This one is over the decision the stop path ACTUALLY makes, across every
// core it would have to end, and the call itself is now unskippable by construction:
// `request_graceful_stop` takes the `MayDrain` only this function produces, so
// deleting the preflight does not turn a test green, it stops compiling.
#[test]
fn the_drain_is_decided_over_every_core_this_stop_would_have_to_end() {
    use super::preflight_teardown;
    let refuse_25040 = |pid: i32| {
        if pid == 25040 { Err("OpenProcess denied".to_string()) } else { Ok(()) }
    };

    // All endable: drain, nothing to borrow.
    let ok = preflight_teardown(&[10, 11], false, refuse_25040).expect("owned cores drain");
    assert!(ok.borrow_authority_for.is_none());

    // THE ONE THAT MATTERS: the un-endable core is not the first in the list. A
    // preflight that checked only the pidfile's claim — the head of this vector —
    // would pass here and drain a core it cannot end.
    let refused = preflight_teardown(&[10, 25040], false, refuse_25040)
        .err()
        .expect("a core this caller cannot end must refuse the drain");
    assert!(refused.contains("OpenProcess denied"), "{refused}");
    assert!(refused.contains("No state was touched"), "{refused}");

    // Same observation, operator present: carried forward to be borrowed AFTER the
    // drain rather than abandoning the stop.
    let escalated = preflight_teardown(&[10, 25040], true, refuse_25040)
        .expect("an operator present proceeds and borrows the privilege later");
    assert_eq!(escalated.borrow_authority_for, Some(25040));

    // Nothing running at all is not a refusal — there is no core to be unable to end.
    assert!(preflight_teardown(&[], false, |_| Err("x".to_string()))
        .expect("no cores, nothing to preflight")
        .borrow_authority_for
        .is_none());
}

// what this catches (Astra's second objection, 2026-09-22): deciding a kill failed
// by probing liveness on the next line. SIGTERM and taskkill are asynchronous, so a
// healthy core is still in the table immediately after — an immediate probe would
// have reported "kill refused" on every successful deploy. The decider is the
// bounded deadline: a pid still present when it expires, and only then.
#[tokio::test]
async fn only_outliving_the_deadline_is_evidence_that_a_kill_did_not_take() {
    use super::exited_within;
    use std::time::Duration;
    // Our own pid cannot exit, so it stands in for a core that refused to go.
    let me = std::process::id() as i32;
    let refused = exited_within(me, Duration::from_millis(300))
        .await
        .expect_err("a pid still alive at the deadline is a failed teardown");
    assert!(refused.contains(&me.to_string()), "the surviving pid is named: {refused}");
    assert!(
        refused.contains("pidfile is left in place"),
        "the claim must survive the process it names: {refused}"
    );
    // And a pid that is gone returns without spending the deadline.
    let started = std::time::Instant::now();
    assert!(exited_within(i32::MAX, Duration::from_secs(30)).await.is_ok());
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "an already-dead pid must not wait out the deadline"
    );
}

// ---------------------------------------------------------------------------
// The stub-core fixture both fault tests below share (Cormac's send-back on #6587: one
// change for the race AND the copy). CONTINUUM_CORE_SOCKET is process-wide and a plain
// `cargo test` runs tests on parallel threads, so exactly ONE stub may be live at a time:
// the env guard holds a static mutex until it drops, serializing any two StubCores even
// when no CI flag separates them. Each stub owns its listener, its orphaned child process
// and the override; the tests own only their assertions.
// ---------------------------------------------------------------------------

/// Serializes every CONTINUUM_CORE_SOCKET override in this binary. Poison is recovered: a
/// panicking holder has already failed on its own merits, and its guard's Drop still restores
/// the env while unwinding — later tests must not inherit that failure as a second one.
#[cfg(unix)]
static STUB_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(unix)]
struct StubGuard {
    previous: Option<String>,
    _lock: std::sync::MutexGuard<'static, ()>,
}

#[cfg(unix)]
impl Drop for StubGuard {
    fn drop(&mut self) {
        match &self.previous {
            Some(v) => std::env::set_var("CONTINUUM_CORE_SOCKET", v),
            None => std::env::remove_var("CONTINUUM_CORE_SOCKET"),
        }
    }
}

/// A stub core: a Unix-socket listener answering shutdown-drain and never answering commit,
/// plus an orphaned child process standing in for the core's pid.
#[cfg(unix)]
struct StubCore {
    target_pid: i32,
    _guard: StubGuard,
}

#[cfg(unix)]
impl StubCore {
    /// `drain_result` is the ShutdownResult-shaped JSON (state_is_durable/summary/receipt) the
    /// stub answers shutdown-drain with; `name` keeps socket paths distinct per test.
    fn answering(name: &str, drain_result: serde_json::Value) -> Self {
        let lock = STUB_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner()); // a panicking holder already failed its own test; its guard restores env while unwinding
        let socket_path = std::env::temp_dir().join(format!("stop-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_file(&socket_path);
        let listener = tokio::net::UnixListener::bind(&socket_path).expect("bind stub socket");

        tokio::spawn(async move {
            if let Ok((mut stream, _)) = listener.accept().await {
                use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
                let mut buf = Vec::new();
                let mut line_buf = [0u8; 4096];
                loop {
                    let n = stream.read(&mut line_buf).await.unwrap_or(0);
                    if n == 0 { break; }
                    buf.extend_from_slice(&line_buf[..n]);
                    if buf.ends_with(b"
") { break; }
                }
                // Decode the request ONCE into a typed shape: no field read by name off a Value,
                // and nothing borrows out of a parse that ends here (the E0597 this stub once carried).
                #[derive(serde::Deserialize)]
                struct StubRequest {
                    command: String,
                    #[serde(rename = "requestId", default)]
                    request_id: u64,
                }
                let parsed: StubRequest = serde_json::from_slice(&buf)
                    .unwrap_or(StubRequest { command: String::new(), request_id: 0 }); // an unreadable request must not hang the stub's single accept: empty command matches no verb, id 0 answers whatever asked
                if parsed.command == "system/shutdown-drain" {
                    let resp = serde_json::json!({"success": true, "result": drain_result, "requestId": parsed.request_id});
                    let payload = resp.to_string().into_bytes();
                    let len = (payload.len() as u32).to_be_bytes();
                    let _ = stream.write_all(&len).await;
                    let _ = stream.write_all(&payload).await;
                    // The core never exits: after the receipt this holds the connection ASYNCHRONOUSLY —
                    // a blocking read here once froze the whole current-thread runtime, and every timeout
                    // in commit_graceful_shutdown needs its thread. When the client gives up and drops,
                    // the read ends; at test end the runtime cancels it. Awaiting that hold in a test
                    // would wait on the very hang this fixture exists to observe.
                    let mut probe = [0u8; 256];
                    loop {
                        match stream.read(&mut probe).await {
                            Ok(0) | Err(_) => break,
                            Ok(_) => {}
                        }
                    }
                }
            }
        });

        // The env override goes under the lock BEFORE any request can arrive, and comes off only
        // when this stub drops. Process-wide variable: without the lock a parallel test's
        // commit_graceful_shutdown could connect to THIS stub (Cormac's race, read from the code).
        let previous = std::env::var("CONTINUUM_CORE_SOCKET").ok();
        std::env::set_var("CONTINUUM_CORE_SOCKET", &socket_path);

        // The target is a real child process, orphaned via sh so init reaps it after the kill — and
        // its stdio detached: inheriting sh's pipes makes output() block until sleep's natural end
        // (120 s) instead of returning the pid when sh exits. A zombie still answers kill(pid, 0),
        // which is how exited_within reads aliveness; init reaping is what keeps that honest.
        let spawned = std::process::Command::new("/bin/sh")
            .args(["-c", "sleep 120 >/dev/null 2>&1 & echo $!"])
            .output()
            .expect("spawn the stub core's process");
        let target_pid: i32 = String::from_utf8_lossy(&spawned.stdout)
            .trim()
            .parse()
            .expect("the stub core's pid parses");

        Self { target_pid, _guard: StubGuard { previous, _lock: lock } }
    }

    /// The shutdown binding commit_graceful_shutdown sends for this stub's target.
    fn target(&self) -> continuum_core::commands::system::shutdown::ShutdownTarget {
        continuum_core::commands::system::shutdown::ShutdownTarget {
            pid: self.target_pid as u32, // the target carries the OS's own unsigned pid; this side kills it signed
            instance: "test-instance".to_string(),
        }
    }
}

/// Every module saved and custody empty: the DURABLE shape production computes state_is_durable()
/// == true from (service_profile.rs — the parsed receipt, not any outer field).
#[cfg(unix)]
fn durable_drain_result() -> serde_json::Value {
    serde_json::json!({
        "state_is_durable": true,
        "summary": "all modules saved",
        "receipt": {"modules": [], "total_ms": 19, "custody": []}
    })
}

/// One endpoint's custody Retained: the parsed receipt computes state_is_durable() == false —
/// the shape this card's fault arrives in.
#[cfg(unix)]
fn incomplete_drain_result() -> serde_json::Value {
    serde_json::json!({
        "state_is_durable": false,
        "summary": "save incomplete: one endpoint's custody was retained",
        "receipt": {
            "modules": [],
            "total_ms": 19,
            "custody": [{"participant": "turn-ingress", "endpoint": "test-endpoint", "process": null, "state": "Retained"}]
        }
    })
}

// what this catches (M5 node c675a0dabe, drained for 2+ hours): a core that returns a
// shutdown-drain receipt but never exits after shutdown-commit. The CLI must FORCE the exit
// where it has authority — never leave a live, drained core — and say so (card db28fd39 review
// item 3). Ok with the process dead is the contract.
#[cfg(unix)] // the stub is a Unix socket, and Windows compiles this bin's tests too
#[tokio::test]
async fn commit_graceful_shutdown_reports_drained_but_not_exited() {
    use super::*;
    let stub = StubCore::answering("drained-no-exit", durable_drain_result());
    // The deadline is INJECTED, so this test costs milliseconds instead of production's two 30 s waits.
    let outcome = commit_graceful_shutdown(stub.target(), std::time::Duration::from_millis(400), true).await;
    assert!(outcome.is_ok(), "a committed core that does not exit must be forced, never merely reported: {outcome:?}");
    assert!(exited_within(stub.target_pid, std::time::Duration::from_secs(5)).await.is_ok(), "the forced target is gone from the process table");
    // The test is named in the cli-handoff job's exact list, so a job executes it forever after
    // (a fault test no job runs is decoration).
}

// what this catches (card 6d74072a, the reopen half db28fd39 could not close over): a stop whose
// drain receipt comes back INCOMPLETE used to refuse BEFORE commit when maintenance asked — leaving
// the core alive, holding its socket and PID, drained of everything it serves, with no fault raised
// and nothing reopened. The gate is gone: the stop completes through the committed half (this stub
// never answers commit, so the forced kill ends it), the result carries Incomplete — which fails
// maintenance non-zero at the policy gate with words naming the loss — and the target is provably
// dead here. Never an Err that strands it alive and drained.
#[cfg(unix)] // the stub is a Unix socket, and Windows compiles this bin's tests too
#[tokio::test]
async fn a_maintenance_stop_whose_receipt_is_incomplete_ends_the_core_instead_of_stranding_it() {
    use super::*;
    let stub = StubCore::answering("incomplete-receipt", incomplete_drain_result());
    let outcome = commit_graceful_shutdown(stub.target(), std::time::Duration::from_millis(400), true).await;
    match outcome {
        Ok(GracefulStop::Incomplete(_)) => {}
        other => panic!("an INCOMPLETE receipt must end the core through the committed half, never strand it: {other:?}"),
    }
    assert!(exited_within(stub.target_pid, std::time::Duration::from_secs(5)).await.is_ok(), "the ended target is gone from the process table");
}

// what this catches (card 6d74072a): maintenance's failure words must name the trade that just
// happened — the core was ended on an INCOMPLETE receipt and unsaved state may be lost. The old
// "maintenance refused" wording claimed nothing ran, which stopped being true when the stranded
// gate came out; words a script reads should say what to do next (scheduler recovery), not send
// someone looking for a core this stop already ended.
// run_window no longer frames work errors with "maintenance refused" either (#6587 send-back):
// the operator must not read a refusal in front of words that say the core was ended.
#[test]
fn the_maintenance_words_name_the_loss_they_cannot_undo() {
    use super::*;

    let err = GracefulStop::Incomplete("two modules did not attest".to_string())
        .require_durable()
        .expect_err("an INCOMPLETE receipt is not durable evidence"); // expect: the test's own precondition
    assert!(err.contains("unsaved state may be lost"), "the trade is named: {err}");
    assert!(err.contains("ended"), "the core's fate is said: {err}");
    assert!(!err.contains("refused"), "nothing was refused any more: {err}");
}