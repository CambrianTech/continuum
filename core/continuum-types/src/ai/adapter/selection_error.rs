//! What a refused selection says to whoever asked for an adapter.

use super::AdapterSelectionError;

impl std::fmt::Display for AdapterSelectionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoEligibleProductionAdapter {
                requested_model,
                requested_device,
                preferred_provider,
                registered_providers,
                non_production_adapters_present,
            } => {
                write!(f, "no production-capable adapter found for ")?;
                if let Some(p) = preferred_provider {
                    write!(f, "preferred_provider='{}' ", p)?;
                }
                if let Some(m) = requested_model {
                    write!(f, "model='{}' ", m)?;
                }
                write!(f, "device={:?}. ", requested_device)?;
                if registered_providers.is_empty() {
                    write!(f, "No adapters are registered. ")?;
                } else {
                    write!(
                        f,
                        "Registered production adapters: {:?}. ",
                        registered_providers
                    )?;
                }
                if *non_production_adapters_present {
                    write!(
                        f,
                        "A non-production adapter (heuristic / canned) IS registered \
                         but the substrate refuses to substitute it for a real model \
                         (per no-fallbacks doctrine). "
                    )?;
                }
                write!(
                    f,
                    "Remediation: install/configure a real-model adapter that supports \
                     this model+device, or route this request through `select()` if \
                     it's a CI/debug context that legitimately wants a non-production \
                     adapter."
                )?;
                Ok(())
            }
        }
    }
}

impl std::error::Error for AdapterSelectionError {}
