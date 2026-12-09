//! A build's receipt: the one file a build-only pass reports its artifact through (or, from the Windows
//! service installer, a deliberate skip or a typed failure). Moved from the CLI's dark build so the
//! installer's receipt forms are public API every platform compiles (card dd66e5e0).

use std::path::{Path, PathBuf};

use super::PublishedCoreError;

/// A per-attempt receipt owned by this invocation, never a cached artifact hint.
/// The build script writes its selected native path only after all checks pass.
pub struct BuildReceipt(pub PathBuf);

impl BuildReceipt {
    pub fn create() -> Result<Self, String> {
        let path =
            std::env::temp_dir().join(format!("continuum-build-{}.receipt", uuid::Uuid::new_v4()));
        continuum_host::durable::write_new(&path, b"")
            .map_err(|e| format!("cannot create build receipt: {e}"))?;
        Ok(Self(path))
    }

    /// `Some(reason)` when the script recorded a deliberate skip (`SKIP: <reason>`) instead of an
    /// artifact path.
    pub fn skipped(&self) -> Result<Option<String>, BuildReceiptError> {
        let report = std::fs::read_to_string(&self.0).map_err(BuildReceiptError::Read)?;
        Ok(report
            .strip_prefix("SKIP: ")
            .map(|reason| reason.trim().to_string()))
    }

    pub fn read_report(&self) -> Result<String, BuildReceiptError> {
        use std::io::Read;
        let mut report = String::new();
        std::fs::File::open(&self.0)
            .and_then(|file| file.take(MAX_RECEIPT_BYTES + 1).read_to_string(&mut report))
            .map_err(BuildReceiptError::Read)?;
        if report.len() > MAX_RECEIPT_BYTES as usize {
            return Err(BuildReceiptError::Oversized {
                limit: MAX_RECEIPT_BYTES,
            });
        }
        Ok(report)
    }

    pub fn deployment_failure(&self) -> Result<Option<PublishedCoreError>, BuildReceiptError> {
        let report = self.read_report()?;
        if report.is_empty() {
            return Ok(None);
        }
        // boundary: this invocation's installer writes the typed failure only on error.
        serde_json::from_str(&report)
            .map(Some)
            .map_err(BuildReceiptError::InvalidFailure)
    }

    pub fn classify_deployment_failure(
        &self,
        original: impl std::fmt::Display,
    ) -> PublishedCoreError {
        match self.deployment_failure() {
            Ok(Some(failure)) => failure,
            Ok(None) => PublishedCoreError::OperationalBlocked(format!("{original}; installer failure classification receipt is empty; no build failure charged")),
            Err(error) => PublishedCoreError::OperationalBlocked(format!("{original}; {error}; installer failure classification unavailable; no build failure charged")),
        }
    }

    pub fn artifact(&self) -> Result<PathBuf, String> {
        let report = self.read_report()?;
        let path = report.strip_suffix('\n').unwrap_or(&report); // No optional framing newline means the entire report is the path.
        if path.is_empty() || path.contains(['\n', '\r', '\0']) || !Path::new(path).is_absolute() {
            return Err("the build did not report one absolute native artifact path".to_string());
        }
        Ok(PathBuf::from(path))
    }
}

impl Drop for BuildReceipt {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// A receipt larger than this is refused: a path, a skip line or a typed failure is far smaller.
const MAX_RECEIPT_BYTES: u64 = 16 * 1024;

/// Why a receipt could not be read as one of its forms.
#[derive(Debug)]
pub enum BuildReceiptError {
    /// The receipt file could not be read.
    Read(std::io::Error),
    /// The receipt is past its bound.
    Oversized { limit: u64 },
    /// The installer's failure receipt is not a typed failure.
    InvalidFailure(serde_json::Error),
}

impl std::fmt::Display for BuildReceiptError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Read(error) => write!(f, "cannot read build receipt: {error}"),
            Self::Oversized { limit } => {
                write!(f, "build receipt exceeds its {limit}-byte boundary")
            }
            Self::InvalidFailure(error) => write!(f, "invalid installer failure receipt: {error}"),
        }
    }
}

impl std::error::Error for BuildReceiptError {}

impl From<BuildReceiptError> for String {
    fn from(error: BuildReceiptError) -> Self {
        error.to_string()
    }
}
