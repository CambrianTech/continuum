//! Where the node's lane decisions are captured (docs/architecture/SELECTION.md; Joel, 2026-11-29: "iterate on real
//! runs"). The durable sink is `continuum-capture`'s, which depends on this crate, so the engine cannot build it: the
//! node's owner of capture (the core, at start, beside the capture writer) attaches it here once, as the plain capture
//! sink `continuum-sage` defines, and every lane built afterwards captures its decisions through it. With none attached
//! the lane captures nothing and pays nothing.

use std::sync::OnceLock;

use continuum_persona_engine::persona::PersonaId;
use continuum_sage::decide::capture::Sink;
use continuum_sage::decide::cases::lane::Lane;

static ATTACHED: OnceLock<Sink<Lane<PersonaId>>> = OnceLock::new();

/// A second attach: the node's lane capture is attached once.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the node's lane capture is attached already")]
pub struct Attached;

/// Attach the node's lane decision capture; a second attach is refused and changes nothing.
pub fn attach(sink: Sink<Lane<PersonaId>>) -> Result<(), Attached> {
    ATTACHED.set(sink).map_err(|_| Attached)
}

/// The attached capture, if any.
pub(super) fn attached() -> Option<Sink<Lane<PersonaId>>> {
    ATTACHED.get().cloned()
}
