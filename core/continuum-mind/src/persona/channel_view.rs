//! `PersonaChannelView` — per-persona perspective on a shared `CoherentUnit`.
//!
//! Per `[[shared-decode-per-persona-perspective]]`: the substrate-shared
//! expensive decode (embedding computation, future STT, video frame
//! decode) lives on the channel item as `OnceLock<Arc<T>>` cells per
//! `[[pass-by-reference-lazy-metadata-with-data]]`. THIS layer is the
//! cheap per-persona perspective above it — identity-aware filtering,
//! ranking, mention detection, perspective summarization.
//!
//! The cost model the substrate earns:
//!
//! - shared decode (item-level): runs ONCE per item, amortized across N
//!   personas — the lazy cell on each `Arc<dyn QueueItemBehavior>` is
//!   populated by whichever persona demands the embedding first; every
//!   subsequent persona gets the cached `Arc<Vec<f32>>` clone
//! - per-persona perspective (this layer): runs N times per cycle but
//!   each pass is cheap — string scans, sender filters, identity-aware
//!   attention. NO inference calls, NO heavy compute.
//!
//! Combined: N personas in a room sharing M arrivals costs
//! `M × decode_cost + N × M × cheap_perspective_cost` per cycle, NOT
//! `N × M × decode_cost`. The flow-geometric proof's persona-day-one
//! delivery rests on this split.

use crate::cognition::conversation::channel_items::ChatQueueItem;
use crate::cognition::conversation::channel_types::{
    ActivityDomain, CoherentUnit, QueueItemBehavior,
};
use crate::cognition::conversation::persona_identity::PersonaIdentity;
use std::sync::Arc;
use uuid::Uuid;

//=============================================================================
// COHERENT INPUT — what cognition's analyze() consumes per channel-tick
//=============================================================================

/// Per-channel typed input cognition's `analyze()` receives.
///
/// One `CoherentInput` per channel-with-work per service cycle, per
/// `[[cognition-batches-per-channel-adapter]]`. Production callers go
/// through `evaluator::analyze_burst` (task #248) which takes a single
/// `CoherentInput` and fires the gate ONCE per burst.
///
/// Per `[[strong-typing-across-boundaries]]`: each variant carries the
/// per-domain shape cognition needs. Adding a new channel adds a new
/// variant; every consumer's match is forced to extend coverage.
#[derive(Debug, Clone)]
pub enum CoherentInput {
    /// Aggregated chat burst — multiple messages from one room
    /// collapsed into a single coherent input for cognition.
    Chat(ChatCoherentInput),

    /// Catch-all for domains whose per-persona interpret layer hasn't
    /// landed yet (Voice/Task/Background). PR A ships ChatChannelView;
    /// subsequent PRs add domain-specific views and replace this
    /// branch with typed variants per `[[strong-typing-across-boundaries]]`.
    Other {
        domain: ActivityDomain,
        item_count: usize,
        window_span_ms: u64,
    },
}

impl CoherentInput {
    pub fn domain(&self) -> ActivityDomain {
        match self {
            CoherentInput::Chat(_) => ActivityDomain::Chat,
            CoherentInput::Other { domain, .. } => *domain,
        }
    }
}

/// Chat-specific aggregated input. Fields the cognition layer needs
/// to reason about a burst of chat messages WITHOUT re-traversing the
/// individual items.
#[derive(Debug, Clone)]
pub struct ChatCoherentInput {
    /// The room all items in this burst came from. Consolidation
    /// enforces single-room grouping per the existing
    /// `ChatQueueItem::should_consolidate_with` semantics.
    pub primary_room: Uuid,

    /// How many raw messages collapsed into this burst.
    pub burst_message_count: usize,

    /// Temporal span of the burst (largest item.timestamp - anchor).
    pub window_span_ms: u64,

    /// Concatenated "Sender: message" lines across the burst. Newest
    /// last; cognition's prompt assembly uses this as a recent-room-
    /// transcript chunk.
    pub aggregated_content: String,

    /// Name of the most recent sender in the burst (the one who
    /// effectively triggered the persona's attention). Empty when the
    /// burst has no chat items (shouldn't happen if drain_batch is
    /// honest, but kept defensive).
    pub last_sender_name: String,

    /// `true` iff any item in the burst named THIS persona (case-
    /// insensitive substring match on the persona's name). The
    /// identity-aware perspective: same burst can be "mentions
    /// Maya" from Maya's view AND "mentions nobody" from Helper's
    /// view, even though the underlying items are identical.
    pub anyone_mentioned_persona: bool,

    /// Shared embedding of the burst's anchor item. SAME `Arc<Vec<f32>>`
    /// across all personas viewing the same burst — proves the
    /// `[[shared-decode-per-persona-perspective]]` doctrine concretely:
    /// the expensive compute happens ONCE on the item; every persona's
    /// `ChatChannelView::interpret` reads the same cached cell.
    pub burst_embedding: Arc<Vec<f32>>,
}

//=============================================================================
// PERSONA CHANNEL VIEW — the per-persona interpret trait
//=============================================================================

/// Per-channel, per-persona perspective layer on a `CoherentUnit`.
///
/// One impl per channel type. The trait stays narrow on purpose: the
/// substrate-shared expensive decode lives on the channel item (lazy
/// cells); this layer is the CHEAP per-persona transform above it.
///
/// `identity: &PersonaIdentity` is the identity-aware seam — chat's
/// mention detection routes through `identity.mentions(text)` (word-
/// boundary, not substring; see [`PersonaIdentity::mentions`]
/// docstring). Future video views can attribute gaze/attention by
/// identity, etc. Threaded explicitly so the substrate's per-persona
/// perspective is a pure-function dependency, not a runtime side-
/// channel.
///
/// Per `[[strong-typing-across-boundaries]]` (task #247): the identity
/// is a TYPE, not a name string + id pair, so callers can't
/// accidentally re-introduce the substring-match bug class by swapping
/// out the helper.
///
/// Each view names the one unit shape it reads (`Unit`), so a unit of another
/// domain cannot reach it: dispatch narrows the `CoherentUnit` first, and the
/// narrowing is the only way to obtain a view's input.
pub trait PersonaChannelView: Send + Sync {
    type Unit<'a>;
    fn interpret(&self, unit: Self::Unit<'_>, identity: &PersonaIdentity) -> CoherentInput;
}

/// A `CoherentUnit::Chat` burst, narrowed: the only input [`ChatChannelView`] takes.
#[derive(Clone, Copy)]
pub struct ChatBurst<'a> {
    pub items: &'a [Arc<dyn QueueItemBehavior>],
    pub window_span_ms: u64,
    pub primary_room: Uuid,
}

impl<'a> ChatBurst<'a> {
    /// The chat burst inside `unit`, or `None` for a unit of any other domain.
    pub fn of(unit: &'a CoherentUnit) -> Option<Self> {
        match unit {
            CoherentUnit::Chat {
                items,
                window_span_ms,
                primary_room,
            } => Some(Self {
                items,
                window_span_ms: *window_span_ms,
                primary_room: *primary_room,
            }),
            CoherentUnit::Voice { .. }
            | CoherentUnit::Task { .. }
            | CoherentUnit::Background { .. } => None,
        }
    }
}

//=============================================================================
// CHAT CHANNEL VIEW — the first instantiation
//=============================================================================

/// Per-persona view of a `CoherentUnit::Chat` burst. Cheap: walks the
/// items, downcasts to `ChatQueueItem`, aggregates into a typed
/// `ChatCoherentInput`. Calls `item.embedding()` to read the shared
/// lazy cell on the burst's anchor — the SAME Arc every persona sees.
///
/// Identity-aware: `persona_name` controls the `anyone_mentioned_persona`
/// flag. Two personas viewing the SAME burst can get different
/// CoherentInput values for that field — the per-persona perspective
/// in action.
///
/// ## Trait contract: only handles `CoherentUnit::Chat`
///
/// Per `[[no-fallbacks-ever]]`: this view is responsible ONLY for the
/// Chat domain, and its input type says so: it takes a [`ChatBurst`],
/// which only [`ChatBurst::of`] builds from a `CoherentUnit::Chat`. The
/// dispatch layer (`ChannelRegistry::interpret_for_domain`) routes every
/// other unit to the typed `CoherentInput::Other` construction inline.
/// (This view used to take any unit and panic on a non-Chat one; silent
/// fallthrough to `Other` before that was flagged as a fallback that
/// hides dispatch bugs. The type now rules out both.)
pub struct ChatChannelView;

impl PersonaChannelView for ChatChannelView {
    type Unit<'a> = ChatBurst<'a>;

    fn interpret(&self, unit: ChatBurst<'_>, identity: &PersonaIdentity) -> CoherentInput {
        let ChatBurst {
            items,
            window_span_ms,
            primary_room,
        } = unit;
        let mut aggregated = String::new();
        let mut last_sender = String::new();
        let mut anyone_mentioned = false;
        let mut burst_embedding: Option<Arc<Vec<f32>>> = None;
        // Sum across consolidated anchors — an item carrying
        // `consolidated_context: Vec<ConsolidatedContext>` represents
        // itself PLUS all the prior messages it absorbed. The doctrine's
        // load-bearing count is the underlying message count, not the
        // post-consolidation Vec length.
        let mut total_messages: usize = 0;

        for item in items {
            let Some(chat) = item.as_any().downcast_ref::<ChatQueueItem>() else {
                continue;
            };

            // Prior consolidated messages first, then the anchor itself —
            // matches the order ChatQueueItem.consolidate_with_items
            // produces the absorption in.
            for prior in &chat.consolidated_context {
                if !aggregated.is_empty() {
                    aggregated.push('\n');
                }
                aggregated.push_str(&prior.sender_name);
                aggregated.push_str(": ");
                aggregated.push_str(&prior.content);
                if identity.mentions(&prior.content) {
                    anyone_mentioned = true;
                }
            }
            total_messages += chat.consolidated_context.len();

            if !aggregated.is_empty() {
                aggregated.push('\n');
            }
            aggregated.push_str(&chat.sender_name);
            aggregated.push_str(": ");
            aggregated.push_str(&chat.content);
            total_messages += 1;

            last_sender = chat.sender_name.clone();

            if identity.mentions(&chat.content) {
                anyone_mentioned = true;
            }

            // Read the shared embedding lazy cell on the FIRST
            // item — same Arc every persona sees. Read-once
            // keeps the per-persona perspective cheap.
            if burst_embedding.is_none() {
                burst_embedding = Some(chat.embedding());
            }
        }

        CoherentInput::Chat(ChatCoherentInput {
            primary_room,
            burst_message_count: total_messages,
            window_span_ms,
            aggregated_content: aggregated,
            last_sender_name: last_sender,
            anyone_mentioned_persona: anyone_mentioned,
            // Empty Arc<Vec<f32>> sentinel only when the burst
            // had no chat items (defensive — drain_batch should
            // never produce such a burst for ActivityDomain::Chat).
            burst_embedding: burst_embedding.unwrap_or_else(|| Arc::new(Vec::new())),
        })
    }
}

//=============================================================================
// TESTS
//=============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cognition::conversation::channel_items::ChatQueueItem;
    use crate::cognition::conversation::types::SenderType;
    use continuum_base::time::EpochMs;
    use std::sync::OnceLock;

    fn make_chat_arc(
        content: &str,
        sender: &str,
        room: Uuid,
    ) -> Arc<dyn crate::cognition::conversation::channel_types::QueueItemBehavior> {
        Arc::new(ChatQueueItem {
            id: Uuid::new_v4(),
            room_id: room,
            content: content.into(),
            sender_id: Uuid::new_v4(),
            sender_name: sender.into(),
            sender_type: SenderType::Human,
            mentions: false,
            timestamp: EpochMs::now().millis(),
            enqueued_at: EpochMs::now().millis(),
            priority: 0.5,
            consolidated_context: Vec::new(),
            media: Vec::new(),
            embedding_cell: OnceLock::new(),
            #[cfg(any(test, feature = "test-fixtures"))]
            compute_calls: std::sync::atomic::AtomicUsize::new(0),
        })
    }

    /// proves: ChatChannelView::interpret aggregates a burst into a
    /// typed ChatCoherentInput — one input per burst, all items
    /// merged into the aggregated_content field
    #[test]
    fn chat_view_aggregates_burst_into_typed_input() {
        let room = Uuid::new_v4();
        let burst = CoherentUnit::Chat {
            items: vec![
                make_chat_arc("hello team", "Operator", room),
                make_chat_arc("hi there", "Maya", room),
                make_chat_arc("good morning", "Operator", room),
            ],
            window_span_ms: 500,
            primary_room: room,
        };

        let view = ChatChannelView;
        let input = view.interpret(
            ChatBurst::of(&burst).unwrap(),
            &PersonaIdentity::new(Uuid::new_v4(), "Helper"),
        );

        match input {
            CoherentInput::Chat(chat) => {
                assert_eq!(chat.primary_room, room);
                assert_eq!(chat.burst_message_count, 3);
                assert_eq!(chat.window_span_ms, 500);
                assert_eq!(chat.last_sender_name, "Operator");
                assert!(chat.aggregated_content.contains("Operator: hello team"));
                assert!(chat.aggregated_content.contains("Maya: hi there"));
                assert!(chat.aggregated_content.contains("Operator: good morning"));
                // "Helper" was never mentioned in any item
                assert!(!chat.anyone_mentioned_persona);
            }
            other => panic!("expected CoherentInput::Chat, got {other:?}"),
        }
    }

    /// proves: identity-aware perspective — two personas viewing the
    /// SAME burst get DIFFERENT `anyone_mentioned_persona` values
    /// based on their identity. Same shared items, different
    /// per-persona perspective. The doctrine concretely demonstrated.
    #[test]
    fn chat_view_mention_detection_is_identity_aware() {
        let room = Uuid::new_v4();
        let burst = CoherentUnit::Chat {
            items: vec![
                make_chat_arc("hey Maya can you review this?", "Operator", room),
                make_chat_arc("on it", "Maya", room),
            ],
            window_span_ms: 500,
            primary_room: room,
        };

        let view = ChatChannelView;

        // Maya sees herself mentioned
        let maya_input = view.interpret(
            ChatBurst::of(&burst).unwrap(),
            &PersonaIdentity::new(Uuid::new_v4(), "Maya"),
        );
        let maya_mentioned = match &maya_input {
            CoherentInput::Chat(c) => c.anyone_mentioned_persona,
            _ => panic!("expected Chat input"),
        };
        assert!(
            maya_mentioned,
            "Maya should see herself mentioned in 'hey Maya can you review this?'"
        );

        // Helper does NOT see itself mentioned
        let helper_input = view.interpret(
            ChatBurst::of(&burst).unwrap(),
            &PersonaIdentity::new(Uuid::new_v4(), "Helper"),
        );
        let helper_mentioned = match &helper_input {
            CoherentInput::Chat(c) => c.anyone_mentioned_persona,
            _ => panic!("expected Chat input"),
        };
        assert!(
            !helper_mentioned,
            "Helper should NOT see itself mentioned — Maya was named, not Helper"
        );
    }

    /// proves: shared-decode property survives the interpret layer —
    /// two personas calling interpret on the same burst read the SAME
    /// `Arc<Vec<f32>>` for `burst_embedding`. The embedding compute
    /// fires ONCE on the underlying item (whoever called first); both
    /// CoherentInput values carry handles to the same cached Arc.
    ///
    /// This is the doctrine `[[shared-decode-per-persona-perspective]]`
    /// concretely witnessed: the per-persona perspective layer reads
    /// the substrate-shared decode, doesn't re-compute it.
    #[test]
    fn chat_view_burst_embedding_is_arc_shared_across_personas() {
        let room = Uuid::new_v4();
        let items: Vec<Arc<dyn crate::cognition::conversation::channel_types::QueueItemBehavior>> =
            vec![make_chat_arc(
                "the shared content for this test",
                "Operator",
                room,
            )];
        let burst = CoherentUnit::Chat {
            items,
            window_span_ms: 0,
            primary_room: room,
        };

        let view = ChatChannelView;

        // Maya's perspective
        let maya = match view.interpret(
            ChatBurst::of(&burst).unwrap(),
            &PersonaIdentity::new(Uuid::new_v4(), "Maya"),
        ) {
            CoherentInput::Chat(c) => c,
            _ => panic!("expected Chat"),
        };

        // Helper's perspective (different persona, SAME burst)
        let helper = match view.interpret(
            ChatBurst::of(&burst).unwrap(),
            &PersonaIdentity::new(Uuid::new_v4(), "Helper"),
        ) {
            CoherentInput::Chat(c) => c,
            _ => panic!("expected Chat"),
        };

        // Same underlying Arc — the embedding compute fired ONCE on
        // the item's lazy cell; both perspective passes read the
        // cached share.
        assert!(
            Arc::ptr_eq(&maya.burst_embedding, &helper.burst_embedding),
            "burst_embedding must be Arc-shared across personas — \
             interpret() should read the item's cached cell, not recompute"
        );
    }

    // what this catches: a non-Chat unit narrowing into the chat view's input.
    // ChatChannelView is responsible ONLY for Chat units, and `ChatBurst::of` is
    // the only way to build its input, so every other domain must narrow to None
    // (the dispatcher then constructs `CoherentInput::Other` directly). This
    // replaces the old panic-on-wrong-unit guard: the wrong call no longer compiles.
    #[test]
    fn only_a_chat_unit_narrows_into_the_chat_view() {
        let voice = CoherentUnit::Voice {
            items: Vec::new(),
            window_span_ms: 0,
        };
        let task = CoherentUnit::Task {
            items: Vec::new(),
            window_span_ms: 0,
        };
        let background = CoherentUnit::Background {
            items: Vec::new(),
            window_span_ms: 0,
        };
        assert!(ChatBurst::of(&voice).is_none());
        assert!(ChatBurst::of(&task).is_none());
        assert!(ChatBurst::of(&background).is_none());
        let chat = CoherentUnit::Chat {
            items: Vec::new(),
            window_span_ms: 7,
            primary_room: Uuid::nil(),
        };
        assert_eq!(ChatBurst::of(&chat).map(|c| c.window_span_ms), Some(7));
    }
}
