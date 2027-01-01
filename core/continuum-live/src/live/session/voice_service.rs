//! Voice Service - Service layer for voice operations
//!
//! This layer sits between IPC and the domain logic (orchestrator, TTS, etc.)
//! It handles:
//! - UUID validation and parsing
//! - Error handling
//! - Coordination between modules
//!
//! IPC should ONLY call these functions, never touch domain logic directly.

use crate::live::{UtteranceEvent, VoiceOrchestrator, VoiceParticipant};
use uuid::Uuid;

pub struct VoiceService {
    orchestrator: VoiceOrchestrator,
}

impl VoiceService {
    pub fn new() -> Self {
        Self {
            orchestrator: VoiceOrchestrator::new(),
        }
    }

    /// Core-driven join (#58): one participant enters a live call, so the session gains
    /// her — created on the first arrival. The call id IS the airc room id
    /// (`session_id == room_id`, #193 slice B), so there is one identity and no
    /// translation table.
    ///
    /// Returns the parse error loud rather than swallowing it: a call id that is not a
    /// RoomId means the transport's own gate let something through, and silently
    /// declining to register would put us straight back in the invisible state this
    /// exists to end.
    pub fn join_participant(
        &self,
        call_id: &str,
        participant: VoiceParticipant,
    ) -> Result<(), String> {
        let id = Uuid::parse_str(call_id)
            .map_err(|e| format!("call_id '{call_id}' is not a RoomId uuid: {e}"))?;
        self.orchestrator.add_participant(id, id, participant);
        Ok(())
    }

    /// Sessions the orchestrator currently holds — the read side the live-call
    /// projection folds against `CallManager::live_calls()` (#58). The divergence
    /// between the two IS the defect: a live call with no session here is why a
    /// persona sits in a room, present, while `isInCall()` returns false and her
    /// responses are dropped.
    pub fn registered_sessions(&self) -> Vec<(Uuid, Vec<VoiceParticipant>)> {
        self.orchestrator.registered_sessions()
    }

    /// Register a voice session with participants
    pub fn register_session(
        &self,
        session_id: &str,
        room_id: &str,
        participants: Vec<VoiceParticipant>,
    ) -> Result<(), String> {
        let session_uuid =
            Uuid::parse_str(session_id).map_err(|e| format!("Invalid session_id: {e}"))?;

        let room_uuid = Uuid::parse_str(room_id).map_err(|e| format!("Invalid room_id: {e}"))?;

        self.orchestrator
            .register_session(session_uuid, room_uuid, participants);
        Ok(())
    }

    /// Process an utterance and get list of AI responders
    pub fn on_utterance(&self, event: UtteranceEvent) -> Result<Vec<Uuid>, String> {
        Ok(self.orchestrator.on_utterance(event))
    }

    pub fn attendance(&self, activity: Uuid, viewer: Uuid, member: impl FnOnce() -> bool) -> Option<crate::media::openings::Attendance> {
        self.orchestrator.attendance(activity, viewer, member)
    }

    /// The AI persona viewers for a live call — who should SEE its video frames.
    /// Parses the `call_id` string (the airc session id) and returns the session's AI
    /// roster; empty for a malformed id or unknown session (a frame
    /// for a call we don't track simply goes nowhere — never a fabricated viewer).
    pub fn with_video_audience<T>(
        &self,
        call: Uuid,
        received: std::time::Instant,
        deliver: impl FnOnce(super::orchestrator::VideoAudience) -> T,
    ) -> Option<T> {
        self.orchestrator
            .with_video_audience(call, received, deliver)
    }

    pub fn leave_participant(&self, call: Uuid, viewer: Uuid) {
        self.orchestrator.leave_participant(call, viewer);
    }

    pub fn end_session(&self, call: Uuid) {
        self.orchestrator.unregister_session(call);
    }
}

impl Default for VoiceService {
    fn default() -> Self {
        Self::new()
    }
}
