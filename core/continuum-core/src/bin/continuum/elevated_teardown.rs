//! Moved: the teardown DECISION lives in `continuum_cli_lifecycle::elevated_teardown`, and the
//! Windows half that spends the capability lives in `continuum_host::teardown`. This file stays as
//! an empty module because `bin/continuum.rs` declares it behind `#[cfg(windows)]`, and this change
//! deliberately leaves that declaration untouched (a touched file must leave its os-branches clean).
