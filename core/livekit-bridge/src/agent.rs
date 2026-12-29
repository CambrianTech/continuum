//! LiveKit agent management — connects AI personas to LiveKit rooms.
//!
//! Extracted from continuum-core's livekit_agent.rs. This module handles ALL
//! LiveKit WebRTC operations: room connections, audio/video track publishing,
//! STT listener audio streaming. No ort, no VAD, no STT — just transport.

use livekit::options::TrackPublishOptions;
use livekit::prelude::*;
use livekit::webrtc::audio_source::native::NativeAudioSource;
use livekit::webrtc::audio_source::{AudioSourceOptions, RtcAudioSource};
use livekit::webrtc::video_frame::{I420Buffer, VideoFrame, VideoRotation};
use livekit::webrtc::video_source::native::NativeVideoSource;
use livekit::webrtc::video_source::{RtcVideoSource, VideoResolution};
use livekit_api::access_token::{AccessToken, VideoGrants};

use continuum_bridge_protocol::{
    JoinRefused, ParticipantMetadata, ParticipantRole, SAMPLE_RATE,
};

use crate::join_refused::Refusal;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::{mpsc, Mutex, RwLock};
use tracing::{info, warn};

/// Event with optional binary payload (e.g., PCM audio samples).
pub struct EventWithPayload {
    pub event: continuum_bridge_protocol::BridgeEvent,
    pub binary: Option<Vec<u8>>,
}

// =============================================================================
// Constants
// =============================================================================

const DEV_API_KEY: &str = "devkey";
const DEV_API_SECRET: &str = "secret";

// =============================================================================
// Agent — one per AI persona per call
// =============================================================================

/// Server-side LiveKit participant for an AI persona.
/// Publishes TTS audio and avatar video into a LiveKit room.
pub struct Agent {
    room: Room,
    voice: crate::voice::Voice,
    audio_track_sid: String,
    video_source: Mutex<Option<NativeVideoSource>>,
    identity: String,
    display_name: String,
    shutdown_tx: tokio::sync::watch::Sender<bool>,
}

/// Who joins which call, where.
pub struct Joining<'a> {
    pub livekit_url: &'a str,
    pub call_id: &'a str,
    pub persona_id: &'a str,
    pub persona_name: &'a str,
}

impl Agent {
    /// Connect to a LiveKit room as an AI persona.
    pub async fn connect(joining: Joining<'_>, heard: impl Fn(continuum_bridge_protocol::Playout) + Send + 'static) -> Result<Self, String> {
        let Joining { livekit_url, call_id, persona_id, persona_name } = joining;
        let metadata = ParticipantMetadata::new(ParticipantRole::AiPersona);
        let token = generate_token(persona_id, persona_name, call_id, true, &metadata)?;

        let mut room_opts = RoomOptions::default();
        room_opts.auto_subscribe = false;
        let (room, _room_events) = Room::connect(livekit_url, &token, room_opts)
            .await
            .map_err(|e| format!("Failed to connect agent: {}", e))?;

        info!(
            "🔊 Agent '{}' connected to room '{}'",
            persona_name, call_id
        );

        // Create and publish audio track
        let audio_source = NativeAudioSource::new(
            AudioSourceOptions::default(),
            SAMPLE_RATE,
            1,      // mono
            crate::voice::AHEAD_MS,
        );
        let audio_track = LocalAudioTrack::create_audio_track(
            &format!("{}-voice", persona_id),
            RtcAudioSource::Native(audio_source.clone()),
        );
        let audio_pub = room
            .local_participant()
            .publish_track(
                LocalTrack::Audio(audio_track),
                TrackPublishOptions {
                    source: TrackSource::Microphone,
                    ..Default::default()
                },
            )
            .await
            .map_err(|e| format!("Failed to publish audio track: {}", e))?;

        let audio_track_sid: String = audio_pub.sid().into();
        info!(
            "🔊 Audio track published: {}",
            &audio_track_sid[..8.min(audio_track_sid.len())]
        );

        let (shutdown_tx, _shutdown_rx) = tokio::sync::watch::channel(false);
        let (voice, playing) = crate::voice::voice(audio_source, heard);
        tokio::spawn(playing); // ends when the agent, and her voice with it, is dropped

        Ok(Self {
            room,
            voice,
            audio_track_sid,
            video_source: Mutex::new(None),
            identity: persona_id.to_string(),
            display_name: persona_name.to_string(),
            shutdown_tx,
        })
    }

    /// Queue `say` behind what she is saying. Never waits: the core is told what is heard. Handed back when her voice has
    /// ended.
    fn speak(&self, say: crate::voice::Say) -> Result<(), crate::voice::Say> {
        self.voice.say(say)
    }

    /// Publish RGBA video frame as avatar.
    pub async fn publish_video_frame(
        &self,
        rgba: &[u8],
        width: u32,
        height: u32,
    ) -> Result<(), String> {
        let mut vs = self.video_source.lock().await;
        let source = match vs.as_ref() {
            Some(s) => s,
            None => {
                // Lazily create video source on first frame
                let new_source = NativeVideoSource::new(VideoResolution { width, height }, false);
                let video_track = LocalVideoTrack::create_video_track(
                    &format!("{}-avatar", self.identity),
                    RtcVideoSource::Native(new_source.clone()),
                );
                self.room
                    .local_participant()
                    .publish_track(
                        LocalTrack::Video(video_track),
                        TrackPublishOptions::default(),
                    )
                    .await
                    .map_err(|e| format!("Failed to publish video track: {}", e))?;
                info!("📹 Video track published for '{}'", self.display_name);
                &*vs.insert(new_source)
            }
        };

        // Convert RGBA to I420
        let mut buffer = I420Buffer::new(width, height);
        rgba_to_i420_into(rgba, &mut buffer, width, height);

        let frame = VideoFrame {
            rotation: VideoRotation::VideoRotation0,
            buffer,
            timestamp_us: 0,
        };
        source.capture_frame(&frame);
        Ok(())
    }

    /// Publish transcription subtitle via data channel.
    pub async fn publish_transcription(&self, text: &str) -> Result<(), String> {
        let payload = serde_json::json!({
            "speaker_id": self.identity,
            "speaker_name": self.display_name,
            "text": text,
            "language": "en",
            "final": true,
        });
        self.room
            .local_participant()
            .publish_data(DataPacket {
                payload: payload.to_string().into_bytes(),
                topic: Some("transcription".to_string()),
                reliable: true,
                ..Default::default()
            })
            .await
            .map_err(|e| format!("Failed to publish transcription: {}", e))?;
        Ok(())
    }

    pub fn audio_track_sid(&self) -> &str {
        &self.audio_track_sid
    }

    pub async fn disconnect(&self) {
        info!("🔊 Agent '{}' disconnecting", self.identity);
        let _ = self.shutdown_tx.send(true);
        let _ = self.room.close().await;
    }
}

// =============================================================================
// AgentManager — manages agents + STT listeners across calls
// =============================================================================

type AgentKey = (String, String);

/// Manages all LiveKit agents and STT listeners.
pub struct AgentManager {
    pub(crate) cameras: crate::camera::Cameras,
    pub(crate) voices: crate::voice_in::Voices,
    agents: RwLock<HashMap<AgentKey, Arc<Agent>>>,
    /// Each call's listener room. A room's own loop lets go of it when the room ends (`start_listener`).
    listeners: Arc<crate::listeners::Listeners<Room>>,
    livekit_url: String,
    /// Channel to send CONTROL events back to core (JSON plane).
    audio_tx: mpsc::UnboundedSender<EventWithPayload>,
    /// Channel to send continuous MEDIA frames back to core (binary plane —
    /// identity bound once via MediaChannelOpened, then [magic][kind][ch]+payload).
    media_tx: mpsc::UnboundedSender<crate::publication::Outbound>,
}

/// Bridge-assigned inbound channel ids (its own send-direction namespace).
static NEXT_IN_CHANNEL: std::sync::atomic::AtomicU16 = std::sync::atomic::AtomicU16::new(1);

impl AgentManager {
    pub fn new(
        livekit_url: String,
        audio_tx: mpsc::UnboundedSender<EventWithPayload>,
        media_tx: mpsc::UnboundedSender<crate::publication::Outbound>,
        cameras: crate::camera::Cameras,
    ) -> Self {
        Self {
            cameras,
            voices: Default::default(),
            agents: RwLock::new(HashMap::new()),
            listeners: Arc::default(),
            livekit_url,
            audio_tx,
            media_tx,
        }
    }

    /// Connect an agent for a persona.
    pub async fn join_room(
        &self,
        call_id: &str,
        user_id: &str,
        display_name: &str,
    ) -> Result<String, String> {
        let key = (call_id.to_string(), user_id.to_string());

        // Check if already connected
        {
            let agents = self.agents.read().await;
            if let Some(agent) = agents.get(&key) {
                return Ok(agent.audio_track_sid().to_string());
            }
        }

        let (to_core, call, user) = (self.audio_tx.clone(), call_id.to_string(), user_id.to_string());
        let heard = move |playout| {
            let event = continuum_bridge_protocol::BridgeEvent::AgentPlayout { call_id: call.clone(), user_id: user.clone(), playout };
            let _ = to_core.send(EventWithPayload { event, binary: None }); // the core is gone: nobody waits for it
        };
        let agent = Agent::connect(Joining { livekit_url: &self.livekit_url, call_id, persona_id: user_id, persona_name: display_name }, heard).await?;
        let sid = agent.audio_track_sid().to_string();
        let agent = Arc::new(agent);
        self.agents.write().await.insert(key, agent);
        Ok(sid)
    }

    /// Disconnect an agent.
    pub async fn leave_room(&self, call_id: &str, user_id: &str) {
        let key = (call_id.to_string(), user_id.to_string());
        if let Some(agent) = self.agents.write().await.remove(&key) {
            agent.disconnect().await;
        }
    }

    /// Disconnect all agents for a call.
    pub async fn leave_all(&self, call_id: &str) {
        let keys: Vec<AgentKey> = {
            let agents = self.agents.read().await;
            agents
                .keys()
                .filter(|(c, _)| c == call_id)
                .cloned()
                .collect()
        };
        for (c, u) in keys {
            self.leave_room(&c, &u).await;
        }
    }

    /// Have an agent say `say`. Always answered: an agent that is not in the call says nothing, and the core is told so.
    pub(crate) async fn speak(&self, call_id: &str, user_id: &str, say: crate::voice::Say) {
        let key = (call_id.to_string(), user_id.to_string());
        let unsaid = match self.agents.read().await.get(&key) {
            Some(agent) => agent.speak(say).err(),
            None => Some(say),
        };
        if let Some(crate::voice::Say { utterance, .. }) = unsaid {
            let playout = continuum_bridge_protocol::Playout::Failed { utterance, why: "no agent of hers is in the call".to_owned() };
            let event = continuum_bridge_protocol::BridgeEvent::AgentPlayout { call_id: key.0, user_id: key.1, playout };
            let _ = self.audio_tx.send(EventWithPayload { event, binary: None }); // the core is gone: nobody waits for it
        }
    }

    /// Publish transcription subtitle for an agent.
    pub async fn publish_transcription(
        &self,
        call_id: &str,
        user_id: &str,
        text: &str,
    ) -> Result<(), String> {
        let key = (call_id.to_string(), user_id.to_string());
        let agents = self.agents.read().await;
        let agent = agents.get(&key).ok_or("Agent not found")?;
        agent.publish_transcription(text).await
    }

    /// Publish video frame for an agent.
    pub async fn publish_video_frame(
        &self,
        call_id: &str,
        user_id: &str,
        rgba: &[u8],
        width: u32,
        height: u32,
    ) -> Result<(), String> {
        let key = (call_id.to_string(), user_id.to_string());
        let agents = self.agents.read().await;
        let agent = agents.get(&key).ok_or("Agent not found")?;
        agent.publish_video_frame(rgba, width, height).await
    }

    /// Start STT listener — subscribes to human audio tracks and streams
    /// raw PCM back to core via the audio_tx channel.
    pub async fn start_listener(&self, call_id: &str) -> Result<(), Refusal> {
        // The core holds a call's room from `ListenerReady` to its `RoomDisconnected`, so a room already held
        // says it again: a core that asks for a room the bridge is in has lost one of the two.
        let ready = |join| {
            let _ = self.audio_tx.send(EventWithPayload {
                event: continuum_bridge_protocol::BridgeEvent::ListenerReady {
                    call_id: call_id.to_string(),
                    join,
                },
                binary: None,
            });
        };
        if self.listeners.if_held(call_id, ready).await {
            info!(
                "🎤 STT listener already active for {}",
                &call_id[..8.min(call_id.len())]
            );
            return Ok(());
        }

        let listener_id = format!("stt-{}", &call_id[..8.min(call_id.len())]);
        let metadata = ParticipantMetadata::new(ParticipantRole::SttListener);
        // A token that could not be made: no server is asked, and asking again makes the same one.
        let token = generate_token(&listener_id, "STT", call_id, true, &metadata)
            .map_err(|why| Refusal { refused: JoinRefused::Rejected, why })?;

        // One try for one command. The core holds the calls that want a room and asks again on its own clock;
        // the SDK's retries would be a second owner of that, back to back with no wait, while every other
        // command waits behind this one.
        let mut options = RoomOptions::default();
        options.join_retries = 0;
        let patience = options.connect_timeout;
        let (room, mut room_events) = Room::connect(&self.livekit_url, &token, options)
            .await
            .map_err(|e| Refusal::of(&e, patience))?;

        info!(
            "🎤 STT listener connected to room '{}'",
            &call_id[..8.min(call_id.len())]
        );

        let serving = self.listeners.admit(call_id, room).await;
        ready(serving.join);

        let audio_tx = self.audio_tx.clone();
        let listeners = Arc::clone(&self.listeners);
        let call_id_owned = call_id.to_string();
        let mut forwarders = Forwarders {
            call_id: call_id.to_string(),
            media: self.media_tx.clone(),
            cameras: self.cameras.clone(),
            voices: self.voices.clone(),
            running: Default::default(),
        };

        // The room's loop: a forwarder per subscribed track, and the participants and the room's end told to core.
        tokio::spawn(async move {
            // The SDK's reason, when it gave one: its events also just end, once this side closed the room.
            let mut reason = None;
            while let Some(event) = room_events.recv().await {
                match event {
                    RoomEvent::TrackSubscribed {
                        track,
                        publication,
                        participant,
                    } => forwarders.start(track, &publication, &participant),
                    RoomEvent::TrackUnsubscribed { publication, .. } => {
                        forwarders.running.stop(&publication.sid());
                    }
                    // A camera turned off is a mute: the publication stays and its frames stop. Its forwarder
                    // ends, so its channel closes and the core stops showing its last frame as now; a new one
                    // starts when the camera is back.
                    RoomEvent::TrackMuted {
                        publication: TrackPublication::Remote(publication),
                        ..
                    } if publication.kind() == TrackKind::Video => {
                        forwarders.running.stop(&publication.sid());
                    }
                    RoomEvent::TrackUnmuted {
                        participant: Participant::Remote(participant),
                        publication: TrackPublication::Remote(publication),
                    } if publication.kind() == TrackKind::Video => {
                        if let Some(track) = publication.track() {
                            forwarders.start(track, &publication, &participant);
                        }
                    }
                    RoomEvent::ParticipantConnected(p) => {
                        let meta = ParticipantMetadata::from_json(&p.metadata());
                        let is_visible = meta
                            .as_ref()
                            .map(|m| {
                                m.role == ParticipantRole::Human
                                    || m.role == ParticipantRole::AiPersona
                            })
                            .unwrap_or(true);
                        if is_visible {
                            let _ = audio_tx.send(EventWithPayload {
                                event: continuum_bridge_protocol::BridgeEvent::ParticipantJoined {
                                    call_id: call_id_owned.clone(),
                                    identity: p.identity().to_string(),
                                    name: p.name().to_string(),
                                },
                                binary: None,
                            });
                        }
                    }
                    RoomEvent::ParticipantDisconnected(p) => {
                        let _ = audio_tx.send(EventWithPayload {
                            event: continuum_bridge_protocol::BridgeEvent::ParticipantLeft {
                                call_id: call_id_owned.clone(),
                                identity: p.identity().to_string(),
                            },
                            binary: None,
                        });
                    }
                    RoomEvent::Disconnected { reason: said } => {
                        reason = Some(said);
                        break;
                    }
                    _ => {}
                }
            }
            // Every room joined says its end, once, whatever ended it: the core keeps a call's room until
            // then. Let go before saying so: a StartListener the core sends on hearing it joins anew.
            let (end, reason) = crate::room_end::ended(reason);
            info!("🎤 STT listener out of its room: {reason}");
            listeners.release(&call_id_owned, &serving.room).await;
            let _ = audio_tx.send(EventWithPayload {
                event: continuum_bridge_protocol::BridgeEvent::RoomDisconnected {
                    call_id: call_id_owned,
                    join: serving.join,
                    end,
                    reason,
                },
                binary: None,
            });
        });

        Ok(())
    }

    /// Stop STT listener for a call.
    pub async fn stop_listener(&self, call_id: &str) {
        if let Some(room) = self.listeners.take(call_id).await {
            info!(
                "🎤 Stopping STT listener for {}",
                &call_id[..8.min(call_id.len())]
            );
            let _ = room.close().await;
        }
    }
}

// =============================================================================
// A listener room's forwarders
// =============================================================================

/// The forwarders of one listener room, and what each is started with.
struct Forwarders {
    call_id: String,
    media: mpsc::UnboundedSender<crate::publication::Outbound>,
    cameras: crate::camera::Cameras,
    voices: crate::voice_in::Voices,
    running: crate::publication::Subscriptions<TrackSid>,
}

impl Forwarders {
    /// Start the forwarder of a subscribed track, in place of any it has: a person's audio to the core's speech
    /// recognizer, a persona's voice into the ring the core makes for it, a person's or a persona's video. A participant
    /// whose metadata names no role is a person in a browser.
    fn start(
        &mut self,
        track: RemoteTrack,
        publication: &RemoteTrackPublication,
        participant: &RemoteParticipant,
    ) {
        let role = ParticipantMetadata::from_json(&participant.metadata()).map(|meta| meta.role);
        let person = matches!(role, None | Some(ParticipantRole::Human));
        let speaker_name = participant.name().to_string();
        let sid = publication.sid();
        let about = crate::camera::Track {
            call_id: self.call_id.clone(),
            speaker_id: participant.identity().to_string(),
            speaker_name: speaker_name.clone(),
            track_sid: sid.to_string(),
            offered: {
                let livekit::track::TrackDimension(width, height) = publication.dimension();
                (width, height)
            },
        };
        // The channel a forwarded track's frames and its close travel under: an id only a forwarder takes.
        let media = self.media.clone();
        let channel = || {
            let id = NEXT_IN_CHANNEL.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            crate::publication::Channel::new(id, media)
        };
        match track {
            RemoteTrack::Audio(audio) if role == Some(ParticipantRole::AiPersona) => {
                let voices = self.voices.clone();
                self.running.start(sid, crate::voice_in::forward(voices, channel(), audio, about));
            }
            RemoteTrack::Audio(_) if !person => {} // an agent that is no mind: nobody here listens to it
            RemoteTrack::Audio(audio) => {
                info!("🎤 Subscribed to audio from '{speaker_name}'");
                // reads LiveKit audio and sends raw PCM to core for VAD/STT processing
                self.running
                    .start(sid, forward_audio_to_core(audio, channel(), about));
            }
            RemoteTrack::Video(_) if !(person || role == Some(ParticipantRole::AiPersona)) => {}
            RemoteTrack::Video(video) => {
                info!("👁 Subscribed to video from '{speaker_name}'");
                let cameras = self.cameras.clone();
                self.running
                    .start(sid, crate::camera::forward(cameras, channel(), video, about));
            }
        }
    }
}

// =============================================================================
// Audio stream forwarder — LiveKit → core (raw PCM)
// =============================================================================

/// Read audio frames from a LiveKit audio track and forward as raw PCM to core.
/// Core handles VAD/STT — bridge just transports bytes.
async fn forward_audio_to_core(
    audio_track: RemoteAudioTrack,
    media_tx: crate::publication::Channel,
    track: crate::camera::Track,
) {
    use futures_util::StreamExt;
    use livekit::webrtc::audio_stream::native::NativeAudioStream;

    let mut stream = NativeAudioStream::new(
        audio_track.rtc_track(),
        SAMPLE_RATE as i32,
        1, // mono
    );

    // BIND ONCE, THEN STREAM (binary plane, 2026-09-01): the old shape sent a
    // JSON `AudioFrame` event — four identity strings, a serialize here and a
    // DOUBLE parse in core — 50×/sec/speaker. Identity now binds once; every
    // frame after is [magic][kind][channel] + raw PCM.
    let channel = media_tx.id();
    let crate::camera::Track {
        call_id,
        speaker_id,
        speaker_name,
        track_sid,
        offered: _, // a voice has no picture
    } = track;
    let open = continuum_bridge_protocol::BridgeEvent::MediaChannelOpened {
        channel,
        kind: continuum_bridge_protocol::MediaKind::AudioPcm,
        call_id,
        speaker_id,
        speaker_name: speaker_name.clone(),
        track_sid,
    };
    if let Err(e) =
        crate::publication::Outbound::control(open).and_then(|event| media_tx.send(event))
    {
        warn!("audio open failed: {e}");
        return;
    }

    let mut frame_count: u64 = 0;
    while let Some(frame) = stream.next().await {
        frame_count += 1;
        let samples: &[i16] = frame.data.as_ref();

        if frame_count == 1 {
            info!(
                "🎤 First audio frame from '{}': {} samples, sr={} → binary ch {}",
                speaker_name,
                samples.len(),
                frame.sample_rate,
                channel
            );
        }

        // Raw PCM to core (LE bytes) — core does VAD/STT.
        let mut pcm_bytes: Vec<u8> = Vec::with_capacity(samples.len() * 2);
        for s in samples {
            pcm_bytes.extend_from_slice(&s.to_le_bytes());
        }

        if media_tx
            .send(crate::publication::Outbound::Payload(
                continuum_bridge_protocol::MediaKind::AudioPcm,
                channel,
                pcm_bytes,
            ))
            .is_err()
        {
            warn!("🎤 Media channel closed for '{}'", speaker_name);
            break;
        }
    }

    info!("🎤 Audio stream ended for '{}'", speaker_name);
}

// =============================================================================
// Helpers
// =============================================================================

fn generate_token(
    identity: &str,
    name: &str,
    room: &str,
    can_publish: bool,
    metadata: &ParticipantMetadata,
) -> Result<String, String> {
    let api_key = std::env::var("LIVEKIT_API_KEY").unwrap_or_else(|_| DEV_API_KEY.to_string());
    let api_secret =
        std::env::var("LIVEKIT_API_SECRET").unwrap_or_else(|_| DEV_API_SECRET.to_string());
    AccessToken::with_api_key(&api_key, &api_secret)
        .with_identity(identity)
        .with_name(name)
        .with_metadata(&metadata.to_json())
        .with_grants(VideoGrants {
            room_join: true,
            room: room.to_string(),
            can_publish,
            can_subscribe: true,
            can_publish_data: true,
            ..Default::default()
        })
        .to_jwt()
        .map_err(|e| format!("Failed to generate token: {}", e))
}

/// Convert RGBA to I420 into a LiveKit I420Buffer (matches frame_publisher.rs).
fn rgba_to_i420_into(rgba: &[u8], buffer: &mut I420Buffer, width: u32, height: u32) {
    let w = width as usize;
    let h = height as usize;
    let (data_y, data_u, data_v) = buffer.data_mut();

    for y in 0..h {
        for x in 0..w {
            let i = (y * w + x) * 4;
            let r = rgba[i] as i32;
            let g = rgba[i + 1] as i32;
            let b = rgba[i + 2] as i32;

            data_y[y * w + x] = (((66 * r + 129 * g + 25 * b + 128) >> 8) + 16).clamp(0, 255) as u8;

            if y % 2 == 0 && x % 2 == 0 {
                let uv_idx = (y / 2) * (w / 2) + (x / 2);
                data_u[uv_idx] =
                    (((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128).clamp(0, 255) as u8;
                data_v[uv_idx] =
                    (((112 * r - 94 * g - 18 * b + 128) >> 8) + 128).clamp(0, 255) as u8;
            }
        }
    }
}
