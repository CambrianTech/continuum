//! ChannelElement — one room message as a reference-passed, content-addressed
//! frame whose derived artifacts are computed ONCE and shared across every persona.
//!
//! This is the CBAR reference-passed-frame analog from
//! [`docs/architecture/CONCURRENT-MIND-AND-GOVERNOR.md`] §3.3. CBAR computes a
//! frame's grayscale / pyramid ONCE and lets every analyzer *reference* it; each
//! analyzer's interpretation is its own. Here the "frame" is a chat message and the
//! shared upstream artifacts are its decoded text and true sender (and, when a reader
//! needs them, vision-description / transcription / an embedding in recall's space). 14
//! personas reading the same message must not decode it 14 times — the artifact is a
//! property of the CONTENT, not of the persona reading it
//! ([[embeddings-are-per-content-computed-once-shared]],
//! [[consolidate-before-concern-shared-elements-via-cache]]).
//!
//! ## What is and isn't stored here
//!
//! airc is the system of record for messages — the full history is durable and
//! searchable there. A `ChannelElement` is a *reference view* of an airc
//! [`TranscriptEvent`] plus its lazily-computed derived artifacts; it is **never** a
//! parallel copy of the message store ([[persona-is-a-client]], the compression
//! principle). The [`ChannelElementCache`] is a bounded working set of shared
//! artifacts keyed to airc's stable `EventId`, not a durable store — eviction just
//! means the next access re-resolves and re-shares.
//!
//! An element once carried a lazily computed embedding from a lexical embedder that no
//! reader ever asked for, in a different space from recall's; it held a failed embed as
//! that element's vector for its life. It is deleted (2026-12-22); an embedding returns
//! when a reader needs one, from recall's embedder.

use std::sync::Arc;

use airc_core::TranscriptEvent;
use uuid::Uuid;

/// One room message + its shared derived artifacts. Reference-passed
/// (`Arc<ChannelElement>`); one per airc message, handed to every persona.
pub struct ChannelElement {
    /// The airc message this element wraps. airc is the system of record; this is a
    /// reference view, never a parallel store.
    event: TranscriptEvent,
    /// Text body extracted once (None for non-text events).
    text: Option<String>,
    /// The envelope's TRUE author for a `chat/send` line (the human/web identity),
    /// `None` for a plain `say()` (transport peer IS the author). See `sender_id()`.
    logical_sender: Option<Uuid>,
}

impl ChannelElement {
    /// Build an element around an airc event.
    ///
    /// Text recovery goes through BOTH on-wire room-turn shapes, via the same ONE
    /// `chat_transcript_message` decoder as persona perception and the positron
    /// projection: a peer's plain-text `say()` (`Body::Text`) AND a human/web
    /// `chat/send` (`Body::Json` chat_transcript envelope). Task #177 live diagnosis
    /// (2026-07-16): this was the THIRD surface with the text-only blindness — human
    /// chat lines became `text: None` elements, so every ChannelDigest (every tick's
    /// room context) silently omitted them and personas read an active room as
    /// "quiet". The envelope also carries the TRUE logical sender (the human's
    /// identity), which `sender_id()` exposes so digests attribute the words to the
    /// speaker, not to the core's relay peer.
    fn new(event: TranscriptEvent) -> Self {
        // The ONE room-turn decoder (cognition::conversation::room_event::room_turn_from_event) recovers
        // text + logical sender for BOTH wire shapes. A non-turn (presence,
        // event-bridge, decode error) is simply a text-less element here; the
        // skip-reason visibility lives on the perception path.
        let (text, logical_sender) = match crate::cognition::conversation::room_event::room_turn_from_event(&event)
        {
            Ok((sender, text)) => (Some(text), Some(sender)),
            Err(_) => (None, None),
        };
        Self { event, text, logical_sender }
    }

    /// The airc message this element references.
    pub fn event(&self) -> &TranscriptEvent {
        &self.event
    }

    /// airc's stable identity for this message (the element's cache key).
    pub fn event_id(&self) -> Uuid {
        self.event.event_id.as_uuid()
    }

    /// The message text, if it has a text body.
    pub fn text(&self) -> Option<&str> {
        self.text.as_deref()
    }

    /// Who actually said this: the envelope's logical sender for a `chat/send`
    /// (the human/web identity that authored the line), else the transport peer
    /// (a persona's own `say()`). Attribution recovery, never fabrication — both
    /// candidates are real identities on the event.
    pub fn sender_id(&self) -> Uuid {
        match self.logical_sender {
            Some(sender) => sender,
            None => self.event.peer_id.as_uuid(),
        }
    }
}

/// What one element holds in RAM, in the ballpark the shed decision needs (no serialization):
/// the struct and its text (counted twice: the extracted copy and the event body it came from).
/// Error bound: headers and a non-text body are not counted; they are small next to the text.
impl continuum_kernel::system_resources::memory_pressure::ByteSized for ChannelElement {
    fn byte_size(&self) -> u64 {
        let text = self.text.as_ref().map_or(0, String::len) as u64;
        std::mem::size_of::<Self>() as u64 + 2 * text
    }
}

/// The shared element working set: airc `EventId` → one `Arc<ChannelElement>`,
/// handed to every persona so artifacts are computed once and referenced by all.
/// Process-lifetime and rebuildable (airc is the system of record), so RAM sizes it: it answers
/// to the memory pressure monitor as a background cache and sheds least recently used first,
/// never by an entry count (Cormac on the pattern; Joel, 2026-10-29).
pub struct ChannelElementCache {
    elements: Arc<continuum_kernel::system_resources::memory_pressure::ShedLru<Uuid, ChannelElement>>,
}

impl Default for ChannelElementCache {
    fn default() -> Self {
        Self::new()
    }
}

impl ChannelElementCache {
    pub fn new() -> Self {
        Self {
            elements: Arc::new(continuum_kernel::system_resources::memory_pressure::ShedLru::new(
                "channel_elements",
                continuum_kernel::system_resources::MemoryPriority::Background,
            )),
        }
    }

    /// Answer to the memory pressure monitor: it reads this cache's bytes and asks it to shed.
    pub fn register(&self, monitor: &continuum_kernel::system_resources::MemoryPressureMonitor) {
        self.elements.register(monitor);
    }

    /// Resolve the shared element for an airc message. The FIRST caller constructs
    /// it; every caller after (any persona) gets the SAME `Arc` — one element,
    /// shared, artifacts computed once. Keyed by airc's stable `EventId`.
    pub fn get_or_insert(&self, event: TranscriptEvent) -> Arc<ChannelElement> {
        let id = event.event_id.as_uuid();
        self.elements.get_or_insert_with(id, || ChannelElement::new(event))
    }

    /// Resolve a batch of messages to their shared elements at once — the
    /// consolidation read (a channel's recent window, not a per-message loop).
    pub fn get_or_insert_batch(
        &self,
        events: impl IntoIterator<Item = TranscriptEvent>,
    ) -> Vec<Arc<ChannelElement>> {
        events.into_iter().map(|e| self.get_or_insert(e)).collect()
    }

    /// Number of shared elements currently resident.
    pub fn len(&self) -> usize {
        self.elements.len()
    }

    pub fn is_empty(&self) -> bool {
        self.elements.is_empty()
    }

    /// Give back at least `bytes`, least recently used first (what the monitor's shed does).
    #[cfg(test)]
    fn shed(&self, bytes: u64) -> u64 {
        self.elements.shed(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use airc_core::{
        Body, ClientId, EventId, Headers, MentionTarget, PeerId, RoomId, TranscriptKind,
    };

    fn make_event(text: Option<&str>, lamport: u64) -> TranscriptEvent {
        TranscriptEvent {
            event_id: EventId::new(),
            room_id: RoomId::new(),
            peer_id: PeerId::new(),
            client_id: ClientId::new(),
            kind: TranscriptKind::Message,
            occurred_at_ms: 1_000_000 + lamport,
            lamport,
            target: MentionTarget::Room(RoomId::new()),
            headers: Headers::default(),
            body: text.map(Body::text),
            attachment: None,
            receipt: None,
            metadata: serde_json::Value::Null,
        }
    }

    // what this catches: #177's THIRD blind surface, fixed. A human/web `chat/send`
    // rides the wire as a Body::Json chat_transcript envelope — as_text() is None, and
    // before this fix the element got `text: None`, so every ChannelDigest (every
    // tick's room context) silently omitted human chat and personas read an active
    // room as "quiet" (live, 2026-07-16: Atlas said exactly that 16 min after an
    // operator message). The element must recover the text through the ONE
    // chat_transcript decoder AND attribute the LOGICAL sender (the human identity in
    // the envelope), not the relay peer that published it.
    #[tokio::test]
    async fn chat_send_envelope_yields_text_and_logical_sender() {
        use crate::routing::airc_realtime::{
            AircRealtimeDelivery, AircRealtimeEnvelope, AircRealtimePayload,
            AircRealtimePayloadRef, AircRealtimeSchema,
        };
        use crate::routing::airc_realtime_wire::{body_for_envelope, headers_for_envelope};

        let human = Uuid::new_v4(); // the operator identity chat/send carries
        let envelope = AircRealtimeEnvelope {
            event_id: Uuid::new_v4(),
            room_id: RoomId::new().as_uuid(),
            source_id: airc_core::PeerId::from_uuid(human),
            target_id: None,
            created_at_ms: 1,
            delivery: AircRealtimeDelivery::Durable,
            trace_id: None,
            payload: AircRealtimePayload::ExistingSchema {
                payload: AircRealtimePayloadRef::inline(
                    AircRealtimeSchema::ChatTranscript,
                    serde_json::json!({
                        "messageId": Uuid::new_v4().to_string(),
                        "text": "Asha — reply with what you are doing right now.",
                        "senderId": human.to_string(),
                    }),
                ),
            },
        };
        let mut event = make_event(None, 7); // Json body, NOT text
        event.headers = headers_for_envelope(&envelope);
        event.body = Some(body_for_envelope(&envelope).expect("envelope encodes"));

        let cache = ChannelElementCache::new();
        let element = cache.get_or_insert(event);
        assert_eq!(
            element.text(),
            Some("Asha — reply with what you are doing right now."),
            "a human chat line must be VISIBLE in the digest, not a text:None ghost"
        );
        assert_eq!(
            element.sender_id(),
            human,
            "attributed to the human who wrote it, not the relay peer"
        );

        // And the plain-say sibling keeps transport-peer attribution.
        let say = make_event(Some("hello"), 8);
        let say_peer = say.peer_id.as_uuid();
        let el = cache.get_or_insert(say);
        assert_eq!(
            el.sender_id(),
            say_peer,
            "a say() is authored by its transport peer"
        );
    }

    // what this catches: THE REFERENCE-PASSED FRAME — resolving the same airc
    // message twice (two personas) yields the SAME Arc, not two copies. This is
    // what makes "one element, shared by all" structurally true.
    #[tokio::test]
    async fn same_event_resolves_to_shared_arc() {
        let cache = ChannelElementCache::new();
        let event = make_event(Some("the deploy went red"), 1);
        let a = cache.get_or_insert(event.clone());
        let b = cache.get_or_insert(event); // a second persona, same message
        assert!(
            Arc::ptr_eq(&a, &b),
            "same message must be one shared element"
        );
        assert_eq!(cache.len(), 1);
    }

    // what this catches: distinct messages are distinct shared elements (the cache
    // isn't collapsing different messages onto one entry).
    #[tokio::test]
    async fn distinct_events_are_distinct_elements() {
        let cache = ChannelElementCache::new();
        let a = cache.get_or_insert(make_event(Some("first"), 1));
        let b = cache.get_or_insert(make_event(Some("second"), 2));
        assert!(!Arc::ptr_eq(&a, &b));
        assert_eq!(cache.len(), 2);
    }

    // what this catches: the working set answering to RAM, not a count: a shed gives back bytes
    // least recently used first, so the cache never grows without limit under pressure. airc stays
    // the system of record, so a shed element just re-resolves later.
    #[tokio::test]
    async fn the_cache_sheds_its_oldest_elements_by_bytes() {
        let cache = ChannelElementCache::new();
        cache.get_or_insert(make_event(Some("a"), 1));
        cache.get_or_insert(make_event(Some("b"), 2));
        cache.get_or_insert(make_event(Some("c"), 3));
        assert!(cache.shed(1) > 0, "a shed gives back bytes");
        assert_eq!(cache.len(), 2, "the least recently used element went first");
    }

    // what this catches: the batch consolidation read resolves a whole window of
    // messages in one call (a room's recent-N), not a per-message loop.
    #[tokio::test]
    async fn batch_resolves_a_window() {
        let cache = ChannelElementCache::new();
        let elements = cache.get_or_insert_batch(vec![
            make_event(Some("one"), 1),
            make_event(Some("two"), 2),
            make_event(Some("three"), 3),
        ]);
        assert_eq!(elements.len(), 3);
        assert_eq!(cache.len(), 3);
    }
}
