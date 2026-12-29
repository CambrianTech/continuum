use crate::clog_info;
use crate::media::openings::Attendance;
use crate::live::types::*;
use parking_lot::RwLock;
use std::collections::HashMap;
use uuid::Uuid;

/// A registration changes the room and its roster together. Readers take a
/// snapshot before leaving the session owner, including during reconnect.
struct Session {
    changed: std::time::Instant,
    context: ConversationContext,
    participants: Vec<Member>,
}

struct Member {
    participant: VoiceParticipant,
    attendance: Attendance,
}

impl Member {
    fn joined(participant: VoiceParticipant, room: Uuid) -> Self {
        Self { participant, attendance: Attendance::joined(room) }
    }

    fn receives(&self) -> bool {
        matches!(self.participant.participant_type, SpeakerType::Persona | SpeakerType::Agent)
    }
}

fn roster_changed() {
    crate::media::channels::node().asked.roster_changed();
}

pub struct VoiceOrchestrator {
    sessions: RwLock<HashMap<Uuid, Session>>,
}

impl Default for VoiceOrchestrator {
    fn default() -> Self {
        Self::new()
    }
}

/// Both the room and viewers come from the registered session.
pub struct VideoAudience {
    pub call: Uuid,
    pub room: Uuid,
    pub viewers: Vec<Uuid>,
}

impl Session {
    fn viewers(&self) -> impl Iterator<Item = Uuid> + '_ {
        self.participants.iter().filter(|m| m.receives()).map(|m| m.participant.user_id)
    }
    fn release(call: Uuid, viewer: Uuid) {
        if let Some(buffer) = crate::media::perception_registry().get(&viewer) {
            buffer.close_call(call);
        }
    }

    fn release_all(&self, call: Uuid) {
        for participant in &self.participants {
            Self::release(call, participant.participant.user_id);
        }
    }
}

impl VoiceOrchestrator {
    pub fn new() -> Self {
        Self {
            sessions: RwLock::new(HashMap::new()),
        }
    }

    pub fn register_session(
        &self,
        session_id: Uuid,
        room_id: Uuid,
        participants: Vec<VoiceParticipant>,
    ) {
        let count = participants.len();
        let audio_native_count = participants.iter().filter(|p| p.is_audio_native).count();
        let text_ai_count = participants
            .iter()
            .filter(|p| matches!(p.participant_type, SpeakerType::Persona) && !p.is_audio_native)
            .count();
        let mut sessions = self.sessions.write();
        if let Some(old) = sessions.get(&session_id) {
            old.release_all(session_id);
        }
        sessions.insert(
            session_id,
            Session {
                changed: std::time::Instant::now(),
                context: ConversationContext::new(session_id, room_id),
                participants: participants.into_iter().map(|p| Member::joined(p, room_id)).collect(),
            },
        );
        drop(sessions);
        roster_changed();
        clog_info!(
            "Registered session {} with {} participants ({} text-based AI, {} audio-native)",
            session_id,
            count,
            text_ai_count,
            audio_native_count
        );
    }

    /// Add ONE participant to a session, creating the session if this is the first
    /// (#58 — the core-driven registration path).
    ///
    /// Distinct from [`Self::register_session`] on purpose: that one takes the WHOLE
    /// participant list and REPLACES it, which is the right shape for a client handing
    /// over a fully-formed call. But people join one at a time, so driving that method
    /// per-join would clobber everyone already in the room — each arrival erasing the
    /// last. Joining is an append; only a client snapshotting the whole call is a replace.
    ///
    /// Idempotent per user: re-joining (a reconnect, a duplicate event) updates the
    /// existing entry rather than duplicating her, so a flaky client cannot inflate the
    /// roster.
    pub fn add_participant(&self, session_id: Uuid, room_id: Uuid, participant: VoiceParticipant) {
        let changed = {
            let mut sessions = self.sessions.write();
            let session = sessions.entry(session_id).or_insert_with(|| Session {
                changed: std::time::Instant::now(),
                context: ConversationContext::new(session_id, room_id),
                participants: Vec::new(),
            });
            // A delayed join for the old room cannot grant access to a reused call.
            if session.context.room_id != room_id {
                return;
            }
            match session
                .participants
                .iter_mut()
                .find(|m| m.participant.user_id == participant.user_id)
            {
                Some(existing) => {
                    let changed = std::mem::discriminant(&existing.participant.participant_type)
                        != std::mem::discriminant(&participant.participant_type);
                    if changed {
                        Session::release(session_id, existing.participant.user_id);
                        session.changed = std::time::Instant::now();
                        existing.attendance = Attendance::joined(room_id);
                    }
                    existing.participant = participant.clone();
                    changed
                }
                None => {
                    session.changed = std::time::Instant::now();
                    session.participants.push(Member::joined(participant.clone(), room_id));
                    true
                }
            }
        };
        if changed {
            roster_changed();
        }
        clog_info!(
            "Session {} += {} ({:?})",
            session_id,
            participant.display_name,
            participant.participant_type
        );
    }

    /// Every registered session and its participants — the read side the live-call
    /// projection needs (#58).
    ///
    /// There was no reader at all until now, which is part of why registration being
    /// client-driven went unnoticed for so long: nothing could ask "which sessions does
    /// the core actually think are live?" and compare that to the calls the CallServer is
    /// running. That comparison IS the defect made visible — a call with no registration
    /// is why a persona sits in a room, present and silent, while `isInCall()` returns
    /// false and her responses are dropped.
    ///
    /// Returns a snapshot, not a guard: the caller is a periodic projection, and holding
    /// this lock across an await would put a rendering concern in the audio path.
    pub fn registered_sessions(&self) -> Vec<(Uuid, Vec<VoiceParticipant>)> {
        self.sessions
            .read()
            .iter()
            .map(|(id, session)| (*id, session.participants.iter().map(|m| m.participant.clone()).collect()))
            .collect()
    }

    pub fn unregister_session(&self, session_id: Uuid) {
        let mut sessions = self.sessions.write();
        let Some(old) = sessions.remove(&session_id) else { return };
        old.release_all(session_id);
        drop(sessions);
        roster_changed();
        clog_info!("Unregistered session {}", session_id);
    }

    pub fn leave_participant(&self, call: Uuid, viewer: Uuid) {
        let mut sessions = self.sessions.write();
        if let Some(session) = sessions.get_mut(&call) {
            let before = session.participants.len();
            session.participants.retain(|m| m.participant.user_id != viewer);
            if session.participants.len() == before {
                return;
            }
            session.changed = std::time::Instant::now();
            Session::release(call, viewer);
            drop(sessions);
            roster_changed();
        }
    }

    /// Process utterance and return ALL AI participant IDs (broadcast model)
    /// Each AI will decide if they want to respond via their own logic
    pub fn on_utterance(&self, event: UtteranceEvent) -> Vec<Uuid> {
        clog_info!(
            "Utterance from {}: \"{}...\"",
            event.speaker_name,
            crate::live::audio::tts::truncate_str(&event.transcript, 50)
        );

        let mut sessions = self.sessions.write();
        let Some(session) = sessions.get_mut(&event.session_id) else {
            return Vec::new();
        };
        let speaker = event.speaker_id;
        session.context.add_utterance(event);
        // Get TEXT-BASED AI participants (excluding speaker AND audio-native AIs)
        // Audio-native AIs (Gemini Live, Qwen3-Omni, GPT-4o Realtime) hear raw audio
        // through the mixer's mix-minus stream — sending them transcriptions too would
        // cause them to respond twice (once to audio, once to text).
        session
            .participants
            .iter()
            .map(|m| &m.participant)
            .filter(|p| {
                matches!(p.participant_type, SpeakerType::Persona)
                    && p.user_id != speaker
                    && !p.is_audio_native
            })
            .map(|p| p.user_id)
            .collect()
    }

    /// Camera membership is independent of how each viewer hears audio.
    #[cfg(test)]
    fn video_audience(&self, session_id: Uuid) -> Option<VideoAudience> {
        self.with_video_audience(session_id, std::time::Instant::now(), |a| a)
    }

    /// Resolve one subscriber without collecting a roster. When a call exists,
    /// room membership alone cannot grant access. Ask about native rooms only
    /// outside the roster read, never while another owner might publish.
    pub fn attendance(&self, activity: Uuid, viewer: Uuid, member: impl FnOnce() -> bool) -> Option<crate::media::openings::Attendance> {
        {
            let sessions = self.sessions.read();
            if let Some(session) = sessions.get(&activity) {
                return session.participants.iter().find(|m| m.participant.user_id == viewer && m.receives()).map(|m| m.attendance);
            }
        }
        member().then(|| Attendance::native(activity))
    }

    /// Hold the existing roster read through handle publication only. No decoding,
    /// hashing or awaits here. A leave cannot be overtaken by a detached snapshot.
    pub fn with_video_audience<T>(
        &self,
        session_id: Uuid,
        received: std::time::Instant,
        deliver: impl FnOnce(VideoAudience) -> T,
    ) -> Option<T> {
        let sessions = self.sessions.read();
        let session = sessions.get(&session_id)?;
        if received < session.changed {
            return None;
        }
        let room = session.context.room_id;
        let viewers = session.viewers().collect();
        Some(deliver(VideoAudience {
            call: session_id,
            room,
            viewers,
        }))
    }
}

#[cfg(test)]
#[path = "tests"]
mod tests {
    #[path = "orchestrator_tests.rs"]
    mod suite;
    use super::*;

    // what this catches: an ended or reused call must not leak old frames to a viewer,
    // while the same viewer keeps her other calls and a peer keeps this call.
    #[test]
    fn roster_revokes_only_departing_views_and_rejects_pre_change_frames() {
        use crate::media::{perception_registry, MediaFrame, VideoSource};
        let voice = VoiceOrchestrator::new();
        let call = Uuid::new_v4();
        let other = Uuid::new_v4();
        let viewer = |user_id| VoiceParticipant {
            user_id,
            display_name: "viewer".into(),
            participant_type: SpeakerType::Persona,
            expertise: vec![],
            is_audio_native: false,
        };
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        voice.register_session(call, call, vec![viewer(a), viewer(b)]);
        voice.register_session(other, other, vec![viewer(a)]);
        let separate = Uuid::new_v4();
        voice.register_session(separate, other, vec![viewer(a)]);
        let here = || voice.attendance(separate, a, || unreachable!()).unwrap();
        let first = here();
        assert_eq!(first.room, other);
        assert_eq!(voice.attendance(separate, b, || true), None, "membership cannot bypass the call roster");
        voice.add_participant(separate, other, viewer(a));
        voice.add_participant(separate, other, viewer(b));
        assert_eq!(here(), first, "an update or another viewer joining must not revoke her grant");
        voice.leave_participant(separate, a);
        voice.add_participant(separate, other, viewer(a));
        assert_ne!(here(), first, "the same id returning is a new visit");
        voice.unregister_session(separate);
        assert_eq!(voice.attendance(separate, b, || false), None);
        assert_eq!(voice.attendance(separate, b, || true), Some(Attendance::native(separate)));
        let seed = |user, call| {
            let buffer = perception_registry().handle(user);
            buffer.seed_frame_for_test(
                VideoSource {
                    room: call,
                    call,
                    participant: "speaker".into(),
                    track: "camera".into(),
                },
                MediaFrame::from_bytes(vec![1, 2, 3]),
            );
            buffer
        };
        let first = seed(a, call);
        seed(a, other);
        let second = seed(b, call);
        assert_eq!(first.len(), 2);
        let queued = std::time::Instant::now();
        voice.leave_participant(call, a);
        assert_eq!(first.len(), 1);
        assert_eq!(second.len(), 1);
        assert_eq!(
            voice.video_audience(call).expect("still live").viewers,
            vec![b]
        );
        voice.register_session(call, other, vec![viewer(a)]);
        assert!(second.is_empty());
        assert!(voice.with_video_audience(call, queued, |_| ()).is_none());
        voice.unregister_session(other);
        assert!(first.is_empty());
        perception_registry().remove(&a);
        perception_registry().remove(&b);
    }
    #[test]
    // what this catches: a delayed join cannot enter a recycled call in another room.
    fn test_register_session() {
        let orchestrator = VoiceOrchestrator::new();
        let session_id = Uuid::new_v4();
        let room_id = Uuid::new_v4();
        let participant = VoiceParticipant {
            user_id: Uuid::new_v4(),
            display_name: "Test AI".to_string(),
            participant_type: SpeakerType::Persona,
            expertise: vec!["coding".to_string()],
            is_audio_native: false,
        };

        orchestrator.register_session(session_id, room_id, vec![participant]);

        let audience = orchestrator.video_audience(session_id).expect("registered");
        assert_eq!(audience.room, room_id);
        let next_room = Uuid::new_v4();
        let stale = orchestrator
            .registered_sessions()
            .pop()
            .expect("roster")
            .1
            .pop()
            .expect("participant");
        orchestrator.register_session(session_id, next_room, vec![]);
        orchestrator.add_participant(session_id, room_id, stale);
        assert!(orchestrator.registered_sessions()[0].1.is_empty());
        assert_eq!(
            orchestrator
                .video_audience(session_id)
                .expect("replacement")
                .room,
            next_room
        );
    }

    #[test]
    fn test_broadcast_to_text_based_ais_only() {
        let orchestrator = VoiceOrchestrator::new();
        let session_id = Uuid::new_v4();
        let room_id = Uuid::new_v4();
        let speaker_id = Uuid::new_v4();
        let text_ai_id = Uuid::new_v4();
        let audio_native_ai_id = Uuid::new_v4();

        let text_ai = VoiceParticipant {
            user_id: text_ai_id,
            display_name: "Helper AI".to_string(),
            participant_type: SpeakerType::Persona,
            expertise: vec![],
            is_audio_native: false,
        };

        let audio_native_ai = VoiceParticipant {
            user_id: audio_native_ai_id,
            display_name: "Gemini AI".to_string(),
            participant_type: SpeakerType::Persona,
            expertise: vec![],
            is_audio_native: true,
        };

        orchestrator.register_session(session_id, room_id, vec![text_ai, audio_native_ai]);

        let event = UtteranceEvent {
            session_id,
            speaker_id,
            speaker_name: "test-user".to_string(),
            speaker_type: SpeakerType::Human,
            transcript: "This is a statement".to_string(),
            confidence: 0.95,
            timestamp: 1000,
        };

        let responders = orchestrator.on_utterance(event);
        // Only text-based AI should receive transcription
        assert_eq!(responders.len(), 1);
        assert!(responders.contains(&text_ai_id));
        // Audio-native AI excluded (hears via mixer stream)
        assert!(!responders.contains(&audio_native_ai_id));
    }

    // what this catches: video_viewers returns EVERY AI persona/agent — including
    // audio-native ones (vision is universal, unlike the audio broadcast which excludes
    // them) — and EXCLUDES humans (they see through their own client). The speaker-skip
    // is applied downstream by the ingest fan-out, so a speaker in the roster is still
    // returned here. If this drifts, personas go blind on a call or a human's video is
    // wrongly routed into a PerceptionBuffer.
    #[test]
    fn video_viewers_are_every_ai_including_audio_native_never_humans() {
        let orchestrator = VoiceOrchestrator::new();
        let session_id = Uuid::new_v4();
        let text_ai = Uuid::new_v4();
        let audio_native_ai = Uuid::new_v4();
        let human = Uuid::new_v4();

        let room = Uuid::new_v4();
        orchestrator.register_session(
            session_id,
            room,
            vec![
                VoiceParticipant {
                    user_id: text_ai,
                    display_name: "Helper".into(),
                    participant_type: SpeakerType::Persona,
                    expertise: vec![],
                    is_audio_native: false,
                },
                VoiceParticipant {
                    user_id: audio_native_ai,
                    display_name: "Gemini".into(),
                    participant_type: SpeakerType::Persona,
                    expertise: vec![],
                    is_audio_native: true,
                },
                VoiceParticipant {
                    user_id: human,
                    display_name: "Operator".into(),
                    participant_type: SpeakerType::Human,
                    expertise: vec![],
                    is_audio_native: false,
                },
            ],
        );

        let audience = orchestrator
            .video_audience(session_id)
            .expect("registered call");
        assert_eq!(audience.room, room);
        assert_eq!(audience.call, session_id);
        let viewers = audience.viewers;
        assert_eq!(viewers.len(), 2, "both AIs see; the human does not");
        assert!(viewers.contains(&text_ai));
        assert!(
            viewers.contains(&audio_native_ai),
            "audio-native AIs still SEE — vision is not gated on audio capability"
        );
        assert!(
            !viewers.contains(&human),
            "humans see via their own client, not a buffer"
        );

        // Unknown session → empty (a frame for a call we don't track goes nowhere).
        assert!(orchestrator.video_audience(Uuid::new_v4()).is_none());
    }

    #[test]
    fn test_broadcast_to_all_text_ais() {
        let orchestrator = VoiceOrchestrator::new();
        let session_id = Uuid::new_v4();
        let room_id = Uuid::new_v4();
        let speaker_id = Uuid::new_v4();
        let ai1_id = Uuid::new_v4();
        let ai2_id = Uuid::new_v4();

        let participant1 = VoiceParticipant {
            user_id: ai1_id,
            display_name: "Helper AI".to_string(),
            participant_type: SpeakerType::Persona,
            expertise: vec![],
            is_audio_native: false,
        };

        let participant2 = VoiceParticipant {
            user_id: ai2_id,
            display_name: "Teacher AI".to_string(),
            participant_type: SpeakerType::Persona,
            expertise: vec![],
            is_audio_native: false,
        };

        orchestrator.register_session(session_id, room_id, vec![participant1, participant2]);

        let event = UtteranceEvent {
            session_id,
            speaker_id,
            speaker_name: "test-user".to_string(),
            speaker_type: SpeakerType::Human,
            transcript: "This is a statement, not a question".to_string(),
            confidence: 0.95,
            timestamp: 1000,
        };

        let responders = orchestrator.on_utterance(event);
        assert_eq!(responders.len(), 2);
        assert!(responders.contains(&ai1_id));
        assert!(responders.contains(&ai2_id));
    }
}
