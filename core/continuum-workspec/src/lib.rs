//! The work spec's proof part, as continuum reads and writes it.
//!
//! The spec is a set of documents in CambrianTech/forge-alloy (`spec/formats.md`, read at 98a85f7): a recipe, an
//! order, and a run record of entries, each entry hashed, chained to the one before and signed. Nothing in the spec
//! is code. This crate is the one place continuum turns those rules into bytes:
//!
//! - [`canonical`]: a document's canonical form (RFC 8785 over the spec's values: integers only).
//! - [`Id`]: `sha256:` and the hash of that form, a typed 32 bytes, never a string passed around.
//! - [`proof`]: an entry's proof as the spec writes it (a key and a signature as base64url text). The one file here
//!   that encodes: the spec's wire.
//! - [`Signs`]: whoever holds a key. The crate holds none: the core's key owner implements it, so a key never
//!   leaves its owner and never enters a prompt.
//! - [`keeper`]: what a run's keeper writes so its record admits exactly who holds its seats.
//! - [`record`]: the chain. [`record::verify`] recomputes every id, link and signature from the file alone;
//!   [`record::next`] makes the next entry of a run and signs it.
//!
//! Not here yet, by design of the slice: the trust file (which key is whose), the schema's field rules, and the
//! meaning of each kind. `verify` proves a record was not altered and says which keys signed it; it does not say
//! whose those keys are.

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

pub mod admission;
pub mod canonical;
pub mod id;
pub mod keeper;
pub mod proof;
pub mod record;
pub mod signs;
pub mod time;
mod tests;

pub use canonical::{canonical, NotCanonical};
pub use id::{Id, NotAnId};
pub use proof::Unpadded;
pub use signs::{Signs, PUBLIC_KEY_LEN, SIGNATURE_LEN};
pub use time::Time;
