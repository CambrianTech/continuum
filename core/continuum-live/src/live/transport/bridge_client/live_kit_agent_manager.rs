use super::*;

impl LiveKitAgentManager {
    pub fn new() -> Self {
        Self {
            connection: Mutex::new(None),
            media_dropped: Arc::new(AtomicU64::new(0)),
            enqueue_tally: Mutex::new(super::super::pump_tally::PumpTally::new(std::time::Duration::from_secs(1))),
            drop_tally: Mutex::new(super::super::pump_tally::PumpTally::new(std::time::Duration::from_secs(1))),
            starting: Mutex::new(()),
            transcription_buffer: Arc::new(tokio::sync::Mutex::new(VecDeque::new())),
            changed: Arc::default(),
            unheard: Unheard::default(),
        }
    }

    /// The live connection, or none.
    fn live(&self) -> Option<Arc<Connection>> {
        self.connection.lock().as_ref().filter(|connection| connection.alive()).map(Arc::clone)
    }

    /// The live connection, starting this core's bridge if there is none. Callers that come together share one start.
    ///
    /// A bridge that ended before it answered any command would end so again, and its end is itself what asks for it
    /// next (`Changed`): it is not started again until a call's session begins or ends.
    fn connected(&self) -> Result<Arc<Connection>, String> {
        let _one = self.starting.lock();
        if let Some(live) = self.live() {
            return Ok(live);
        }
        if self.connection.lock().as_ref().is_some_and(|last| !last.answered.load(Ordering::Acquire)) {
            return Err("the bridge ended before it answered anything: it is started again when a call begins or ends".to_string());
        }
        let stream = bridge_process::start().map_err(|why| format!("no bridge: {why}"))?;
        let opened = Connection::open(stream, Arc::clone(&self.changed)).map_err(|e| format!("the bridge's stream: {e}"))?;
        *self.connection.lock() = Some(Arc::clone(&opened));
        // The bridge behind a new connection is in no room: every wanted one is owed on it.
        self.changed.say();
        Ok(opened)
    }

    /// Fire-and-forget media-plane send to `(call, user)`: bind the stream's outbound channel on the live
    /// connection (once), queue the wire-encoded frame for that connection's pump and return. Never blocks the
    /// caller on the socket and never waits for an ack. A frame the queue drops is counted, loudly: media never
    /// starves its producer, and stale media is never written (`media_queue`).
    ///
    /// Grid contract: this is the LOCAL media plane. A remote node never speaks this socket: it acquires a
    /// media handle via a command (grid calls are commands) and its bytes arrive through that handle's plane.
    pub(super) fn send_media(&self, to: MediaOut<'_>, payload: Vec<u8>) -> Result<(), String> {
        // A frame starts no bridge: whoever it is for joined on the one that ended, and is in no room of another.
        let connection = self.live().ok_or("no bridge: the one this stream was joined on has ended")?;
        let channel = connection.out_channel(to.call_id, to.user_id, to.kind)?;
        let item = MediaFrame::new(to.kind, channel, to.dims, payload, to.label);
        let frame_bytes = item.wire_len();
        let kind = to.label;
        // video is latest-wins per channel; a voice is owed whole and in order
        let offered = match to.kind {
            continuum_bridge_protocol::MediaKind::VideoRgba => connection.queue.offer_latest(channel, item),
            _ if connection.queue.owe(item) => Offer::Queued,
            _ => Offer::Closed,
        };
        match offered {
            Offer::Queued => {
                // One summary row per second, not one per frame (12 pumps ×
                // 30 fps blinded the ledger — see pump_tally.rs).
                let summary = self.enqueue_tally.lock().record(frame_bytes as u64, 0);
                if let Some(s) = summary {
                    continuum_base::probe!(
                        class = "media.pump.enqueue",
                        module = "livekit-bridge",
                        kind = kind,
                        frames = s.frames,
                        bytes = s.bytes,
                        span_ms = s.span_ms
                    );
                }
                Ok(())
            }
            Offer::Dropped => {
                let n = self.media_dropped.fetch_add(1, Ordering::Relaxed) + 1;
                // One summary row per second, like enqueue/write — a saturated
                // pump dropped 12,327 frames in eight minutes on 2026-09-05 and
                // the per-frame rows rotated the voice receipt out of the ledger.
                if let Some(s) = self.drop_tally.lock().record(frame_bytes as u64, 0) {
                    continuum_base::probe!(
                        class = "media.pump.drop",
                        module = "livekit-bridge",
                        kind = kind,
                        dropped = s.frames,
                        dropped_total = n,
                        span_ms = s.span_ms
                    );
                }
                if n == 1 || n % 32 == 0 {
                    clog_warn!(
                        "🌉 media pump full — {} frames dropped so far (latest: {})",
                        n,
                        kind
                    );
                }
                Ok(())
            }
            Offer::Closed => Err("the bridge connection ended".to_string()),
        }
    }

    /// Send a command on the live connection and wait for its response (up to 30s).
    pub(super) fn send_command(
        &self,
        command: BridgeCommand,
        binary: Option<&[u8]>,
    ) -> Result<BridgeResponse, String> {
        self.connected()?.command(command, binary)
    }

    // =========================================================================
    // Public API — matches original LiveKitAgentManager interface
    // =========================================================================

    /// Hear every change in what the bridge is owed for its listener rooms. One hearer: the rooms' asker.
    pub fn hear_rooms_changed(&self, hearer: impl Fn() + Send + Sync + 'static) -> Result<(), HearerTaken> {
        self.changed.hear(hearer)
    }

    /// `call`'s session was registered or ended. Registered, its listener room is asked for, whatever ended
    /// its last one; ended, the room it has is left.
    pub fn session_changed(&self, call: &str) {
        let mut connection = self.connection.lock();
        match connection.as_ref() {
            Some(live) if live.alive() => live.rooms.lock().session_changed(call),
            _ => *connection = None, // nothing is held against the next bridge
        }
        drop(connection);
        self.changed.say();
    }

    /// What the bridge is owed for the calls in `wanted`. With no live connection no bridge has said anything,
    /// and every wanted room is owed.
    pub fn owed(&self, wanted: &std::collections::HashSet<String>) -> Vec<Step> {
        match self.connection.lock().as_ref().filter(|connection| connection.alive()) {
            Some(live) => live.rooms.lock().owed(wanted),
            None => Heard::default().owed(wanted),
        }
    }

    /// Ask the bridge for `step` and wait for its answer. A step the bridge did writes nothing here: the bridge
    /// says `ListenerReady` for a room it is in and `RoomDisconnected` for every room it is out of, and the
    /// reader writes what a bridge says in the order it came, so a room that ends as it is joined is not left
    /// marked as held, and a room joined as its last one closes is not taken for closed.
    pub fn settle(&self, step: &Step) -> Result<(), Refused> {
        let connection = self.connected().map_err(Refused::NoBridge)?;
        let command = match step {
            Step::Join(call) => BridgeCommand::StartListener { call_id: call.clone() },
            Step::Leave(call) => BridgeCommand::StopListener { call_id: call.clone() },
        };
        let answer = connection.command(command, None);
        // Read after the answer: a connection that ended under the command has no bridge left to ask again.
        let bridge_gone = !connection.alive();
        match answer {
            Ok(response) if response.success => Ok(()),
            Ok(response) => {
                let refused = response.join_refused;
                let why = refusal(response);
                Err(match refused {
                    Some(JoinRefused::Unavailable { after }) => Refused::Unavailable { why, after },
                    Some(JoinRefused::Rejected) => Refused::Rejected(why),
                    None if bridge_gone => Refused::NoBridge(why),
                    // refused with no kind given by a bridge that is still there: not asked again as it was
                    None => Refused::Rejected(why),
                })
            }
            Err(why) if bridge_gone => Err(Refused::NoBridge(why)),
            // No answer in the time a command waits, from a bridge that is still there. It names no wait of its
            // own: the asker waits no less than the try took, which is that time, measured.
            Err(why) => Err(Refused::Unavailable { why, after: std::time::Duration::ZERO }),
        }
    }

    pub async fn get_or_create_agent(
        &self,
        call_id: &str,
        user_id: &str,
        display_name: Option<&str>,
    ) -> Result<AgentHandle, String> {
        let resp = self.send_command(
            BridgeCommand::JoinRoom {
                call_id: call_id.to_string(),
                user_id: user_id.to_string(),
                display_name: display_name.unwrap_or(user_id).to_string(), // unwrap_or: a participant given no display name is shown by its id, which the room already shows
            },
            None,
        )?;
        if resp.success {
            let sid = resp
                .data
                .and_then(|d| {
                    d.get("audio_track_sid")
                        .and_then(|s| s.as_str().map(|s| s.to_string()))
                })
                .unwrap_or_default(); // unwrap_or_default: a join the bridge acknowledged without a track sid is still a join, and nothing in the tree reads the handle's sid
            Ok(AgentHandle {
                call_id: call_id.to_string(),
                user_id: user_id.to_string(),
                audio_track_sid: sid,
            })
        } else {
            Err(refusal(resp))
        }
    }

    pub async fn remove_agent(&self, call_id: &str, user_id: &str) {
        let Some(live) = self.live() else { return }; // no bridge, so in no room
        let _ = live.command(
            BridgeCommand::LeaveRoom {
                call_id: call_id.to_string(),
                user_id: user_id.to_string(),
            },
            None,
        );
    }

    pub async fn remove_agents_for_call(&self, call_id: &str) {
        let Some(live) = self.live() else { return }; // no bridge, so in no room
        let _ = live.command(
            BridgeCommand::LeaveAllAgents {
                call_id: call_id.to_string(),
            },
            None,
        );
    }

    pub async fn speak_in_call(
        &self,
        call_id: &str,
        user_id: &str,
        text: &str,
        voice: Option<&str>,
        adapter: Option<&str>,
        display_name: Option<&str>,
    ) -> Result<Voiced, String> {
        use crate::live::audio::tts_service;
        use crate::live::avatar::gender::gender_from_identity;
        use crate::live::avatar::types::AvatarGender;

        // Ensure agent exists in bridge
        let _ = self
            .get_or_create_agent(call_id, user_id, display_name)
            .await?;

        // TTS runs HERE in core (uses ort — safe, no webrtc in this process)
        // Name-anchored gender first so the voice matches the persona's NAME +
        // avatar ([[procedural-persona-genesis]]); id-hash only as a fallback.
        let gender = crate::live::avatar::selection::registered_gender(user_id)
            .unwrap_or_else(|| gender_from_identity(user_id)); // unwrap_or_else: a speaker with no registered avatar takes the gender its id hashes to, so its voice is the same every time
        let gender_str = match gender {
            AvatarGender::Male => "male",
            AvatarGender::Female => "female",
            // Neuter (they/them): pass "neutral" — resolve_voice_gendered picks a
            // neutral-tagged voice if the backend has one, else falls through to an
            // identity-seeded pick from the full pool (any voice is coherent with
            // they/them). Forward-compatible with neuter voices as they're added.
            AvatarGender::Neutral => "neutral",
        };

        // Gap #2 ([[procedural-persona-genesis]]): when the persona has no explicit
        // voice, seed the voice pick from its IDENTITY — NOT the literal "default",
        // which hashes to ONE voice and collapses every same-gender persona onto it.
        // The TTS resolver treats an arbitrary string as a gender-filtered per-voice
        // SEED, so `user_id` is exactly the right seed: a stable, UNIQUE voice per
        // persona, coherent with the gender + avatar (all drawn from the same id).
        let voice_seed = match voice {
            Some(v) if !v.is_empty() && v != "default" => v,
            _ => user_id,
        };
        let synthesis =
            tts_service::synthesize_speech_async(text, Some(voice_seed), adapter, Some(gender_str))
                .await
                .map_err(|e| format!("TTS synthesis failed: {}", e))?;

        let duration_ms = synthesis.duration_ms;
        let sample_rate = synthesis.sample_rate;

        // Publish subtitle BEFORE audio
        let _ = self.send_command(
            BridgeCommand::PublishTranscription {
                call_id: call_id.to_string(),
                user_id: user_id.to_string(),
                text: text.to_string(),
                track_sid: String::new(),
                r#final: true,
            },
            None,
        );

        // Her face moves as this is heard, not as it is sent (`began`).
        let mouthing = Mouthing { text: text.to_owned(), samples: synthesis.samples.clone(), sample_rate, duration_ms };
        let utterance = self.say(Speaking { call: call_id.to_owned(), user: user_id.to_owned() }, Some(mouthing), &synthesis.samples)?;
        // the samples go back so the caller can tee the same voice into the native call plane (#193 audio convergence)
        Ok(Voiced { utterance, samples: synthesis.samples, duration_ms, sample_rate })
    }

    /// Send `samples` for `by` to say, as the one utterance of hers that waits. Its answer comes on [`PLAYOUT`] under the
    /// id returned.
    fn say(&self, by: Speaking, mouthing: Option<Mouthing>, samples: &[i16]) -> Result<Utterance, String> {
        let utterance = self.unheard.admit(by.clone(), mouthing)?;
        let to = MediaOut { call_id: &by.call, user_id: &by.user, kind: continuum_bridge_protocol::MediaKind::AudioPcm, dims: None, label: "voice" };
        let sent = self.send_media(to, continuum_bridge_protocol::voice_payload(utterance, samples));
        if sent.is_err() {
            self.unheard.answered(utterance);
        }
        sent.map(|()| utterance)
    }

    pub async fn inject_audio(
        &self,
        call_id: &str,
        user_id: &str,
        samples: Vec<i16>,
    ) -> Result<(), String> {
        self.say(Speaking { call: call_id.to_owned(), user: user_id.to_owned() }, None, &samples).map(|_| ())
    }

    /// Publish an RGBA avatar frame through a persona's LiveKit video track.
    ///
    /// The bridge lazily creates the `NativeVideoSource` + `LocalVideoTrack` on
    /// the first frame (see `Agent::publish_video_frame`), so no explicit track
    /// setup is needed here — the pump just streams frames as the Bevy renderer
    /// produces them. RGBA→I420 conversion happens bridge-side (the only process
    /// that links webrtc). Binary payload = raw RGBA bytes; the bridge trusts
    /// `width`/`height` to interpret them.
    pub async fn publish_video_frame(
        &self,
        call_id: &str,
        user_id: &str,
        rgba: Vec<u8>,
        width: u32,
        height: u32,
    ) -> Result<(), String> {
        // BINARY plane: [w][h] ride as a 4-byte header part; the ~3.7MB RGBA
        // payload is MOVED end-to-end — pump → queue → kernel, zero copies
        // (30fps × N personas forbids any other answer).
        self.send_media(
            MediaOut { call_id, user_id, kind: continuum_bridge_protocol::MediaKind::VideoRgba, dims: Some((width as u16, height as u16)), label: "video-frame" },
            rgba,
        )
    }

    pub async fn add_ambient_source(
        &self,
        call_id: &str,
        source_name: &str,
    ) -> Result<String, String> {
        let resp = self.send_command(
            BridgeCommand::AddAmbient {
                call_id: call_id.to_string(),
                source_name: source_name.to_string(),
            },
            None,
        )?;
        if resp.success {
            Ok(resp
                .data
                .and_then(|d| {
                    d.get("handle")
                        .and_then(|h| h.as_str().map(|s| s.to_string()))
                })
                .unwrap_or_else(|| format!("ambient-{}", call_id))) // unwrap_or_else: the bridge's ambient sink acks without a handle today (see inject_ambient); a call has one bed, named for the call
        } else {
            Err(refusal(resp))
        }
    }

    pub async fn inject_ambient(
        &self,
        call_id: &str,
        handle: &str,
        samples: Vec<i16>,
    ) -> Result<(), String> {
        // Ambient stays on the COMMAND plane: the bridge's ambient sink is a
        // no-op ack today (server.rs dispatches InjectAmbient to `{"ack"}`),
        // so this is not a live per-frame path. When the ambient mixer gets
        // built bridge-side it joins the binary plane with its own MediaKind —
        // do NOT stream a real 50fps bed through here.
        let pcm_bytes = pcm_le_bytes(&samples);
        self.send_command(
            BridgeCommand::InjectAmbient {
                call_id: call_id.to_string(),
                handle: handle.to_string(),
                sample_count: samples.len() as u32,
            },
            Some(&pcm_bytes),
        )
        .map(|_| ())
    }

    pub async fn remove_ambient_source(&self, call_id: &str, handle: &str) -> Result<(), String> {
        let resp = self.send_command(
            BridgeCommand::RemoveAmbient {
                call_id: call_id.to_string(),
                handle: handle.to_string(),
            },
            None,
        )?;
        if resp.success {
            Ok(())
        } else {
            Err(refusal(resp))
        }
    }

    pub async fn start_ambient_audio(&self, call_id: &str) -> Result<(), String> {
        let resp = self.send_command(
            BridgeCommand::AddAmbient {
                call_id: call_id.to_string(),
                source_name: "rain".to_string(),
            },
            None,
        )?;
        if resp.success {
            Ok(())
        } else {
            Err(refusal(resp))
        }
    }

    pub async fn poll_transcriptions(&self, call_id: Option<&str>) -> Vec<TranscriptionEntry> {
        let mut buf = self.transcription_buffer.lock().await;
        if let Some(cid) = call_id {
            let (matching, remaining): (VecDeque<_>, VecDeque<_>) =
                buf.drain(..).partition(|e| e.call_id == cid);
            *buf = remaining;
            matching.into_iter().collect()
        } else {
            buf.drain(..).collect()
        }
    }

    /// `utterance` begins to be heard: the face of whoever says it moves with it. No renderer without `avatar-3d`, so
    /// there it is only taken.
    pub fn began(&self, utterance: Utterance) {
        let waiting = self.unheard.answered(utterance);
        #[cfg(feature = "avatar-3d")]
        if let Some(super::playout::Waiting { by, mouthing: Some(mouthing) }) = waiting {
            self.trigger_speech_animation(&by.user, &mouthing.text, &mouthing.samples, mouthing.sample_rate, mouthing.duration_ms);
        }
        #[cfg(not(feature = "avatar-3d"))]
        drop(waiting);
    }

    /// `utterance`, or the rest of it, is not heard.
    pub fn failed(&self, utterance: Utterance) {
        self.unheard.answered(utterance);
    }

    /// The bridge's connection ended: nothing sent before it is heard.
    pub fn unheard(&self) {
        self.unheard.clear();
    }

    #[cfg(feature = "avatar-3d")]
    pub(super) fn trigger_speech_animation(
        &self,
        user_id: &str,
        text: &str,
        samples: &[i16],
        sample_rate: u32,
        duration_ms: u64,
    ) {
        if let Some(bevy_system) = crate::live::video::bevy_renderer::try_get() {
            use crate::live::session::sentiment::extract_sentiment;
            use crate::live::video::bevy_renderer::SpeechAnimationClip;

            let sentiment = extract_sentiment(text);
            let lip_sync_window_ms = 66u32;
            let mouth_weights = calculate_rms_weights(samples, sample_rate, lip_sync_window_ms);

            if sentiment.emotion != crate::live::video::avatar_types::Emotion::Neutral {
                bevy_system.set_emotion_by_identity(
                    user_id,
                    sentiment.emotion,
                    sentiment.intensity,
                    300,
                );
            }
            if sentiment.gesture != crate::live::video::avatar_types::Gesture::None {
                bevy_system.set_gesture_by_identity(user_id, sentiment.gesture, 2000);
            }
            bevy_system.play_speech_by_identity(
                user_id,
                SpeechAnimationClip {
                    mouth_weights,
                    interval_ms: lip_sync_window_ms,
                    duration_ms,
                },
            );
        }
    }
}

impl Default for LiveKitAgentManager {
    fn default() -> Self {
        Self::new()
    }
}

/// Lightweight handle — actual agent lives in bridge process.
pub struct AgentHandle {
    pub call_id: String,
    pub user_id: String,
    pub audio_track_sid: String,
}

// =============================================================================
// Reader thread — receives responses + pushed events from bridge
/// What a mind was given to say in a call: sent, and answered under `utterance`.
pub struct Voiced {
    pub utterance: Utterance,
    pub samples: Vec<i16>,
    pub duration_ms: u64,
    pub sample_rate: u32,
}

/// Where a media frame goes and what it is: the stream's identity (bound to a channel once per connection),
/// its kind, a video frame's dimensions, and the name its probes carry.
pub(super) struct MediaOut<'a> {
    pub(super) call_id: &'a str,
    pub(super) user_id: &'a str,
    pub(super) kind: continuum_bridge_protocol::MediaKind,
    pub(super) dims: Option<(u16, u16)>,
    pub(super) label: &'static str,
}

/// One bound INBOUND media channel: identity strings held once as `Arc<str>`
/// so the per-frame path clones two pointers, never bytes.
pub(super) struct InMediaBinding {
    pub(super) kind: continuum_bridge_protocol::MediaKind,
    pub(super) call_id: std::sync::Arc<str>,
    pub(super) speaker_id: std::sync::Arc<str>,
    pub(super) speaker_name: std::sync::Arc<str>,
    pub(super) frames: u64,
}
