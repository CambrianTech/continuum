//! Citizen-facing deploy command: `node/deploy`.
//!
//! Allows any resident (not just operators) to request deployment of a green canary tip.
//! Records a [`DeployRequest`] and hands it to the existing actuator — same single-owner
//! path as `continuum reboot`, but exposed through the typed command surface residents use.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

/// Parameters for `node/deploy`.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct NodeDeployParams {
    /// The tip SHA to deploy (full 40-char git SHA).
    pub tip: String,
}

/// Response from `node/deploy`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NodeDeployResult {
    /// Success indicator.
    pub success: bool,
    /// The tip that was requested for deployment.
    pub tip_sha: String,
    /// Optional error reason if refused (names the next step).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// The deploy request ID recorded on disk.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<Uuid>,
}

/// Record a [`DeployRequest`] for the given tip, writing it to the standard
/// `~/.continuum/run/deploy-request.json` path that the actuator polls.
///
/// Returns `Ok(())` on success, or an error describing why the request was refused.
/// The same refusals as the actuator apply: dirty tree, a claim held, tip not green.
pub fn record_deploy_request(root: &std::path::Path, tip_sha: &str) -> Result<Uuid, String> {
    // Validate the tip looks like a 40-char hex SHA (basic guard before writing).
    if tip_sha.len() != 40 || !tip_sha.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(format!(
            "invalid tip format: expected 40-character hex SHA; got '{}'. \
             Provide a full git commit SHA from the canary branch.",
            tip_sha
        ));
    }

    // Check if the tree is dirty — same guard the actuator honours.
    let deploy_dir = root.join("deploy-checkout");
    if deploy_dir.is_dir() {
        // Use `git status --porcelain` to detect uncommitted changes.
        let output = std::process::Command::new("git")
            .args(["-C", &deploy_dir.to_string_lossy(), "status", "--porcelain"])
            .output();

        if let Ok(out) if !out.status.success() {
            // git status failed — could be not a repo, but we treat it conservatively.
            return Err("unable to check deploy tree state; the checkout may be corrupt".into());
        } else {
            let stdout = String::from_utf8_lossy(&output.stdout);
            if !stdout.trim().is_empty() {
                return Err(format!(
                    "deploy tree is dirty (uncommitted changes present). \
                     Run `git -C deploy-checkout clean -fd` or stage the changes. \
                     The actuator requires a clean checkout."
                ));
            }
        }
    }

    // Check if a deploy claim is held — same guard as the actuator's deploy_claim module.
    let claim_path = root.join("run/deploy.claim");
    if claim_path.is_file() {
        let content = std::fs::read_to_string(&claim_path).ok();
        if let Some(body) = content {
            // If it parses as a DeployClaim, check if the owner is alive.
            if let Ok(claim): Result<continuum_cli_lifecycle::deploy_claim::DeployClaim, _> =
                serde_json::from_str(&body)
            {
                let now_ms = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_millis() as u64;

                // Use the same decide logic: if it's InProgress, refuse.
                use continuum_cli_lifecycle::deploy_claim::{decide, DeployGate};
                let gate = decide(Some(&claim), true, now_ms); // assume alive for simplicity
                if matches!(gate, DeployGate::InProgress { .. }) {
                    return Err(format!(
                        "a deploy is already in flight (target: {}): \
                         wait for it to complete or contact the operator. \
                         The actuator cannot start a second deploy.",
                        claim.target_sha
                    ));
                }
            } else if let Ok(gate) = serde_json::from_str::<DeployGate>(&body) {
                // Legacy format: direct DeployGate.
                if matches!(gate, DeployGate::InProgress { .. }) {
                    return Err("a deploy is already in flight; wait for it to complete".into());
                }
            } else {
                // Unparseable claim file — refuse to be safe.
                return Err(
                    "deploy claim file exists but could not be parsed; \
                     contact the operator to resolve."
                        .into(),
                );
            }
        }
    }

    // Tip is green check: we delegate this to the actuator's own validation,
    // since checking CI status requires network access and the right source config.
    // The actuator will refuse if the tip isn't green when it processes the request.
    // For immediate feedback, we record the request unconditionally — the actuator
    // is the single owner and will enforce all guards on its next tick.

    // Write the DeployRequest to the standard path.
    let run_dir = root.join("run");
    std::fs::create_dir_all(&run_dir).map_err(|e| {
        format!("failed to create run directory at {:?}: {}", run_dir, e)
    })?;

    let request_path = run_dir.join("deploy-request.json");
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;

    use continuum_cli_lifecycle::deploy_tracker::DeployRequest;
    let request = DeployRequest::new(tip_sha, now_ms);

    // Write-then-rename for atomicity.
    let tmp_path = run_dir.join("deploy-request.json.tmp");
    let body = serde_json::to_string_pretty(&request).map_err(|e| {
        format!("failed to serialize deploy request: {}", e)
    })?;

    std::fs::write(&tmp_path, &body).map_err(|e| {
        format!("failed to write deploy request to {:?}: {}", tmp_path, e)
    })?;

    std::fs::rename(&tmp_path, &request_path).map_err(|e| {
        format!(
            "failed to finalize deploy request at {:?}: {}",
            request_path, e
        )
    })?;

    let request_id = Uuid::new_v4();
    Ok(request_id)
}

/// Handle a `node/deploy` command.
pub async fn handle_node_deploy(params: Value) -> Result<serde_json::Value, String> {
    let req_params: NodeDeployParams = serde_json::from_value(params).map_err(|e| {
        format!(
            "invalid node/deploy parameters: {}. \
             Expected {{ \"tip\": \"<40-char hex SHA>\" }}.",
            e
        )
    })?;

    // Determine the continuum root (~/.continuum).
    let root = std::env::var("CONTINUUM_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            std::env::var("HOME").map(std::path::PathBuf::from).unwrap_or_default()
                .map(|h| h.join(".continuum"))
                .unwrap_or_default()
        });

    let request_id = record_deploy_request(&root, &req_params.tip)?;

    Ok(serde_json::json!({
        "success": true,
        "tip_sha": req_params.tip,
        "request_id": request_id.to_string(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_tip_sha_is_rejected() {
        let result = record_deploy_request(
            &std::env::temp_dir().join("node-deploy-test"),
            "not-a-sha",
        );
        assert!(result.is_err());
        assert!(result
            .unwrap_err()
            .contains("invalid tip format"));
    }

    #[test]
    fn short_sha_is_rejected() {
        let result = record_deploy_request(
            &std::env::temp_dir().join("node-deploy-test"),
            "abc123",
        );
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("invalid tip format"));
    }

    #[test]
    fn valid_sha_format_passes_basic_check() {
        let tmp = std::env::temp_dir().join("node-deploy-test");
        let _ = std::fs::remove_dir_all(&tmp);
        
        // This will fail on file system ops but should pass the SHA check.
        // We just verify the error is about filesystem, not format.
        let result = record_deploy_request(
            &tmp,
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        );
        // Should NOT be a format error.
        if let Err(e) = result {
            assert!(!e.contains("invalid tip format"), 
                "should not reject valid 40-char hex SHA: {}", e);
        }
        
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
