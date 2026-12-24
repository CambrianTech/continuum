//! Whose a captured call is: this node's own minds, or an outside agent calling through the gateway.
//!
//! The two never share a root and never share a reader by accident. A driver's calls land in their own
//! scope ([`crate::capture::external_class`]); nothing that builds training data reads that scope, and
//! a reader of any scope refuses a call whose cause names a driver wire ([`DriverWire::of`]), which is
//! also how the driver calls recorded beside residents before 2026-12-24 are told apart.

/// Where a capture record came from, carried with the record to the node's writer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// One of this node's own minds or deciders.
    Node,
    /// An outside agent's call through the gateway: recorded for its own inspection, never learned from.
    External,
}

/// The wire an outside agent called on: the cause its captured calls carry. The one owner of these
/// names; the gateway's wires take theirs here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DriverWire {
    OpenAiChat,
    OpenAiResponses,
    AnthropicMessages,
}

impl DriverWire {
    pub const ALL: [Self; 3] = [Self::OpenAiChat, Self::OpenAiResponses, Self::AnthropicMessages];

    /// The cause a call on this wire is recorded with.
    pub const fn cause(self) -> &'static str {
        match self {
            Self::OpenAiChat => "openai_chat",
            Self::OpenAiResponses => "openai_responses",
            Self::AnthropicMessages => "anthropic_messages",
        }
    }

    /// The wire a recorded cause names; `None` for a cause of the node's own minds.
    pub fn of(cause: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|wire| wire.cause() == cause)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: a wire added without its cause being recognised (its calls would read as a
    // resident's and reach a dataset), or a resident cause mistaken for a driver's.
    #[test]
    fn every_wire_is_known_by_its_cause_and_no_resident_cause_is() {
        for wire in DriverWire::ALL {
            assert_eq!(DriverWire::of(wire.cause()), Some(wire));
        }
        for resident in ["stimulus", "chat", "synthetic", "thread", ""] {
            assert_eq!(DriverWire::of(resident), None, "{resident:?}");
        }
    }
}
