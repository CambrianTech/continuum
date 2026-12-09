//! Durable refusal evidence carried by the existing deploy consumer ledger.
//! The consumer owns writes; health readers must not clear evidence or retry a deploy.
//!
//! A refusal is a dated receipt: what was measured, and when. It is never read as the node's state
//! now. Two other facts are told beside it, each from its own owner: an intentional hold on the node
//! (`deploy_hold_file`), and the volume a capacity refusal named, measured again by the caller
//! ([`CapacityNow`]). IntelMac, 2026-12-06: a 12-05 refusal ("used 491.7 GB of 500 GB") was still
//! advertised at 20:00Z with 139 GB free and a measurer's trial deliberately off canary.

use serde::{Deserialize, Serialize};

/// The consumer's resolved build key for one request, retained after adoption.
/// A docs-only tip may name an older binary; unrelated tips cannot reuse this proof.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeploySelection {
    pub request: String,
    pub build: String,
}

impl DeploySelection {
    pub fn satisfies(&self, request: &str, running: &str) -> bool {
        self.request == request
            && crate::deploy_tracker::running_satisfies(running, request, Some(&self.build))
    }
}

#[derive(Debug, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum DeployHealth {
    NoRequest,
    Running,
    Blocked {
        refusal: DeployRefusal,
        /// The volume this refusal measured, when it was a volume-capacity refusal: the caller
        /// measures it again ([`DeployHealth::capacity_probe`]), so the line says what holds now.
        deferral: Option<crate::prebuilt_artifact::ResourceDeferral>,
    },
    /// The node is held on purpose (an operator, or a measurer's lease): the request waits by
    /// intent. A refusal from before the hold is kept as its dated receipt.
    Held {
        hold: crate::deploy_tracker::Hold,
        prior: Option<DeployRefusal>,
    },
    Pending {
        request: crate::deploy_tracker::DeployRequest,
    },
    Unknown {
        reason: String,
    },
}

/// The volume a capacity refusal named, as its owner last published it
/// (`continuum_kernel::paths::artifacts::published_capacity`, read from the disk monitor's sample):
/// this crate does not measure disks, and a health read never starts a sample.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "now", rename_all = "snake_case")]
pub enum CapacityNow {
    Admits,
    Refuses {
        reason: String,
    },
    /// No published sample to judge (the monitor has not published one, or the path does not resolve).
    Unmeasured {
        reason: String,
    },
}

/// Read the existing request, consumer receipt and deploy hold. Missing evidence while a
/// request stands is unknown, including when a full disk prevented its write.
/// This projection never changes any file or takes ownership from the consumer.
pub fn read(root: &std::path::Path, running: &str, now_ms: u64) -> DeployHealth {
    let state = root.join("state");
    let request_text = match std::fs::read_to_string(state.join("deploy-request.json")) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return DeployHealth::NoRequest,
        Err(e) => {
            return DeployHealth::Unknown {
                reason: format!("cannot read deploy request: {e}"),
            }
        }
    };
    let request: crate::deploy_tracker::DeployRequest = match serde_json::from_str(&request_text) {
        Ok(value) => value,
        Err(e) => {
            return DeployHealth::Unknown {
                reason: format!("invalid deploy request: {e}"),
            }
        }
    };
    if crate::deploy_tracker::running_satisfies(running, &request.tip_sha, None) {
        return DeployHealth::Running;
    }
    let text = match std::fs::read_to_string(state.join("deploy-consume-attempts.json")) {
        Ok(text) => text,
        Err(e) => {
            return DeployHealth::Unknown {
                reason: format!(
                    "deploy {} pending without readable consumer evidence: {e}",
                    request.tip_sha
                ),
            }
        }
    };
    #[derive(Deserialize)]
    struct Receipt {
        // Required maps validate the current ledger shape; old receipts are not
        // silently interpreted as a healthy new consumer.
        failures_by_build: std::collections::BTreeMap<String, u32>,
        resource_deferrals:
            std::collections::BTreeMap<String, crate::prebuilt_artifact::ResourceDeferral>,
        refusal: Option<DeployRefusal>,
        selection: Option<DeploySelection>,
    }
    let receipt: Receipt = match serde_json::from_str(&text) {
        Ok(value) => value,
        Err(e) => {
            return DeployHealth::Unknown {
                reason: format!("invalid deploy consumer evidence: {e}"),
            }
        }
    };
    if receipt
        .selection
        .as_ref()
        .is_some_and(|s| s.satisfies(&request.tip_sha, running))
    {
        return DeployHealth::Running;
    }
    let refusal = receipt
        .refusal
        .filter(|r| r.request == request.tip_sha && !r.resolved_by(running));
    // an unreadable hold file holds (`HoldRead::honored`), so it is said as a hold, never skipped
    if let Some(hold) = crate::deploy_hold_file::read(&state)
        .honored()
        .filter(|h| h.is_active(now_ms))
    {
        return DeployHealth::Held {
            hold,
            prior: refusal,
        };
    }
    if let Some(refusal) = refusal {
        let deferral = receipt
            .resource_deferrals
            .get(&refusal.build)
            .filter(|d| {
                refusal.kind == RefusalKind::ResourceAdmission
                    && d.condition == crate::prebuilt_artifact::ResourceCondition::VolumeCapacity
            })
            .cloned();
        return DeployHealth::Blocked { refusal, deferral };
    }
    if !receipt.resource_deferrals.is_empty()
        || receipt.failures_by_build.values().any(|count| *count > 0)
    {
        return DeployHealth::Unknown {
            reason: "deploy failures exist without a matching current refusal receipt".into(),
        };
    }
    DeployHealth::Pending { request }
}

impl DeployHealth {
    /// The volume to read the published capacity of, and the bytes its refusal projected: only a
    /// volume-capacity refusal has one (a filesystem or operational refusal clears by explicit retry).
    pub fn capacity_probe(&self) -> Option<(&std::path::Path, u64)> {
        match self {
            Self::Blocked {
                deferral: Some(d), ..
            } => Some((d.path.as_path(), d.projected_bytes)),
            _ => None,
        }
    }

    /// `capacity`: [`Self::capacity_probe`]'s volume as its owner last published it.
    pub fn line(&self, now_ms: u64, capacity: Option<&CapacityNow>) -> String {
        match self {
            Self::NoRequest | Self::Running => String::new(),
            Self::Blocked { refusal, .. } => {
                let now = match capacity {
                    Some(CapacityNow::Admits) => "; the volume admits it now".to_string(),
                    Some(CapacityNow::Refuses { reason }) => {
                        format!("; the volume still refuses it: {reason}")
                    }
                    Some(CapacityNow::Unmeasured { reason }) => {
                        format!("; the volume now: {reason}")
                    }
                    None => String::new(),
                };
                format!(
                    " · deploy blocked {}s: {}{now}",
                    now_ms.saturating_sub(refusal.since_ms) / 1_000,
                    refusal.receipt(now_ms)
                )
            }
            Self::Held { hold, prior } => {
                let stale = if hold.is_stale(now_ms) {
                    " (stale: confirm it is still real)"
                } else {
                    ""
                };
                let prior = prior.as_ref().map_or_else(String::new, |r| {
                    format!("; before it, {}", r.receipt(now_ms))
                });
                format!(
                    " · deploy held {}s{stale}: {}{prior}",
                    now_ms.saturating_sub(hold.created_ms) / 1_000,
                    hold.reason
                )
            }
            Self::Pending { request } => format!(
                " · deploy pending: {} for {}s",
                request.tip_sha,
                now_ms.saturating_sub(request.requested_ms) / 1_000
            ),
            Self::Unknown { reason } => format!(" · deploy state unknown: {reason}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RefusalKind {
    /// A particular published candidate has not passed source authorization yet.
    SourceAuthorization,
    ResourceAdmission,
    CheckoutDirty,
    AttemptsExhausted,
    HandoffFailed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeployRefusal {
    pub request: String,
    pub build: String,
    pub kind: RefusalKind,
    pub reason: String,
    pub since_ms: u64,
    pub observed_ms: u64,
}

impl DeployRefusal {
    /// A retry updates evidence without making a continuing refusal look new.
    /// A different requested or attempted build starts a distinct incident.
    pub fn observe(
        previous: Option<&Self>,
        request: &str,
        build: &str,
        kind: RefusalKind,
        reason: &str,
        now_ms: u64,
    ) -> Self {
        let since_ms = match previous {
            Some(old) if old.request == request && old.build == build && old.kind == kind => {
                old.since_ms
            }
            _ => now_ms,
        };
        Self {
            request: request.into(),
            build: build.into(),
            kind,
            reason: reason.into(),
            since_ms,
            observed_ms: now_ms,
        }
    }

    /// The refusal as its receipt: what was refused and how long ago it was last measured.
    pub fn receipt(&self, now_ms: u64) -> String {
        format!(
            "{:?} measured {}s ago: {}",
            self.kind,
            now_ms.saturating_sub(self.observed_ms) / 1_000,
            self.reason
        )
    }

    /// Installer handoff is not confirmation. Only an observed running revision
    /// satisfying this incident's requested build resolves the evidence.
    pub fn resolved_by(&self, running: &str) -> bool {
        crate::deploy_tracker::running_satisfies(running, &self.request, Some(&self.build))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: lost/full-disk or corrupt evidence being reported healthy,
    // and a health read mutating the consumer's durable incident.
    #[test]
    fn projection_requires_evidence_and_never_clears_it() -> Result<(), Box<dyn std::error::Error>>
    {
        let root = tempfile::tempdir()?;
        let state = root.path().join("state");
        std::fs::create_dir(&state)?;
        let request_path = state.join("deploy-request.json");
        let ledger_path = state.join("deploy-consume-attempts.json");
        std::fs::write(&request_path, r#"{"tip_sha":"docs-tip","requested_ms":10}"#)?;
        assert!(matches!(
            read(root.path(), "old", 30),
            DeployHealth::Unknown { .. }
        ));
        std::fs::write(&ledger_path, "{")?;
        assert!(matches!(
            read(root.path(), "old", 30),
            DeployHealth::Unknown { .. }
        ));
        let refusal = DeployRefusal::observe(
            None,
            "docs-tip",
            "core-build",
            RefusalKind::ResourceAdmission,
            "disk full",
            10,
        );
        let evidence = serde_json::to_vec(&serde_json::json!({
            "failures_by_build": {}, "resource_deferrals": {}, "refusal": refusal,
            "selection": {"request": "docs-tip", "build": "core-build"}
        }))?;
        std::fs::write(&ledger_path, &evidence)?;
        assert!(matches!(
            read(root.path(), "old", 30),
            DeployHealth::Blocked { .. }
        ));
        assert!(matches!(
            read(root.path(), "core-build", 30),
            DeployHealth::Running
        ));
        assert_eq!(std::fs::read(&ledger_path)?, evidence);
        std::fs::write(&request_path, r#"{"tip_sha":"new-tip","requested_ms":20}"#)?;
        assert!(matches!(
            read(root.path(), "core-build", 30),
            DeployHealth::Pending { .. }
        ));
        Ok(())
    }

    // An older fallback can recover serving without satisfying the requested tip.
    #[test]
    fn fallback_adoption_does_not_report_the_newer_request_running(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let root = tempfile::tempdir()?;
        let state = root.path().join("state");
        std::fs::create_dir(&state)?;
        std::fs::write(
            state.join("deploy-request.json"),
            r#"{"tip_sha":"newer-tip","requested_ms":10}"#,
        )?;
        let refusal = DeployRefusal::observe(
            None,
            "newer-tip",
            "old-build",
            RefusalKind::HandoffFailed,
            "fallback failed",
            10,
        );
        std::fs::write(
            state.join("deploy-consume-attempts.json"),
            serde_json::to_vec(&serde_json::json!({
                "failures_by_build": {}, "resource_deferrals": {}, "refusal": refusal,
                "selection": {"request": "newer-tip", "build": "new-build"}
            }))?,
        )?;
        assert!(matches!(
            read(root.path(), "old-build", 30),
            DeployHealth::Pending { .. }
        ));
        assert!(matches!(
            read(root.path(), "new-build", 30),
            DeployHealth::Running
        ));
        Ok(())
    }

    // what this catches: a docs-only request stays pending after its binary lands,
    // or an old request's build mapping incorrectly satisfies a superseding request.
    #[test]
    fn selected_build_proves_only_its_own_request() {
        let selection = DeploySelection {
            request: "docs-tip".into(),
            build: "core-build".into(),
        };
        assert!(selection.satisfies("docs-tip", "core-build"));
        assert!(!selection.satisfies("new-tip", "core-build"));
        assert!(!selection.satisfies("docs-tip", "old-build"));
    }

    // what this catches (IntelMac 2026-12-06): a day-old capacity refusal advertised as the node's state
    // while the volume had room and a measurer held the node on purpose. A live hold is said as a hold,
    // with the refusal kept as a dated receipt; an expired hold leaves the refusal, its volume named for
    // a fresh measurement; a filesystem refusal names no volume to sample.
    #[test]
    fn a_held_node_says_its_hold_and_a_refusal_stays_a_dated_receipt(
    ) -> Result<(), Box<dyn std::error::Error>> {
        const DAY_MS: u64 = 86_400_000;
        let root = tempfile::tempdir()?;
        let state = root.path().join("state");
        std::fs::create_dir(&state)?;
        std::fs::write(
            state.join("deploy-request.json"),
            r#"{"tip_sha":"tip","requested_ms":10}"#,
        )?;
        let refusal = DeployRefusal::observe(
            None,
            "tip",
            "build",
            RefusalKind::ResourceAdmission,
            "used 491 GB",
            10,
        );
        let deferral = crate::prebuilt_artifact::ResourceDeferral {
            condition: crate::prebuilt_artifact::ResourceCondition::VolumeCapacity,
            path: root.path().join("artifacts"),
            projected_bytes: 7,
            reason: "used 491 GB".into(),
        };
        let ledger = |deferral: &crate::prebuilt_artifact::ResourceDeferral| {
            serde_json::to_vec(&serde_json::json!({
                "failures_by_build": {}, "resource_deferrals": {"build": deferral}, "refusal": refusal, "selection": null
            }))
        };
        std::fs::write(
            state.join("deploy-consume-attempts.json"),
            ledger(&deferral)?,
        )?;
        let hold = crate::deploy_tracker::Hold {
            reason: "a trial measures this node".into(),
            created_ms: DAY_MS,
            ttl_ms: Some(DAY_MS / 2),
            owner: crate::deploy_tracker::HoldOwner::Operator,
        };
        std::fs::write(state.join("deploy-hold"), serde_json::to_vec(&hold)?)?;

        let held = read(root.path(), "running", DAY_MS + 1_000);
        assert!(
            matches!(&held, DeployHealth::Held { prior: Some(r), .. } if r.reason == "used 491 GB")
        );
        assert_eq!(
            held.capacity_probe(),
            None,
            "a held node is not measured as blocked"
        );
        let line = held.line(DAY_MS + 1_000, None);
        assert!(
            line.contains("deploy held 1s: a trial measures this node"),
            "{line}"
        );
        assert!(
            line.contains("ResourceAdmission measured 86400s ago: used 491 GB"),
            "{line}"
        );

        let blocked = read(root.path(), "running", DAY_MS * 2);
        assert_eq!(
            blocked.capacity_probe(),
            Some((root.path().join("artifacts").as_path(), 7))
        );
        let line = blocked.line(DAY_MS * 2, Some(&CapacityNow::Admits));
        assert!(
            line.contains("measured 172799s ago: used 491 GB; the volume admits it now"),
            "{line}"
        );

        let filesystem = crate::prebuilt_artifact::ResourceDeferral {
            condition: crate::prebuilt_artifact::ResourceCondition::UnmeasuredFilesystem,
            ..deferral
        };
        std::fs::write(
            state.join("deploy-consume-attempts.json"),
            ledger(&filesystem)?,
        )?;
        assert_eq!(
            read(root.path(), "running", DAY_MS * 2).capacity_probe(),
            None
        );
        Ok(())
    }

    // what this catches: retries hiding incident age or another build clearing a refusal.
    #[test]
    fn refusal_retains_age_until_the_matching_revision_runs() {
        let first = DeployRefusal::observe(
            None,
            "request-a",
            "build-a",
            RefusalKind::ResourceAdmission,
            "disk",
            10,
        );
        let retry = DeployRefusal::observe(
            Some(&first),
            "request-a",
            "build-a",
            RefusalKind::ResourceAdmission,
            "disk still full",
            40,
        );
        assert_eq!(retry.since_ms, 10);
        assert_eq!(retry.observed_ms, 40);
        assert!(!retry.resolved_by("build-b"));
        assert!(retry.resolved_by("build-a"));
        let next = DeployRefusal::observe(
            Some(&retry),
            "request-b",
            "build-b",
            RefusalKind::ResourceAdmission,
            "disk",
            50,
        );
        assert_eq!(next.since_ms, 50);
    }
}
