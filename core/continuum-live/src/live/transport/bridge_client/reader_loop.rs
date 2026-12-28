use super::*;

pub(super) fn reader_loop(
    mut stream: Stream,
    connection: &Arc<Connection>,
) {
    let mut buf = vec![0u8; 4 * 1024 * 1024];
    let mut data = Vec::new();

    // Audio processing state per speaker (call_id + speaker_id → VAD state)
    let mut audio_processors: HashMap<String, AudioProcessor> = HashMap::new();
    // Inbound binary media channels (bound once via MediaChannelOpened).
    let mut tracks = Tracks { bound: HashMap::new(), owed: Arc::clone(connection), regions: crate::media::frame_block::node, place: None, join: crate::media::camera_files::place };

    loop {
        let n = match stream.read(&mut buf) {
            Ok(n) if n > 0 => n,
            ended => {
                let why = match ended {
                    Err(cause) => cause.to_string(),
                    Ok(_) => "the bridge closed it".to_string(),
                };
                clog_warn!("🌉 Bridge connection ended: {why}");
                break;
            }
        };

        data.extend_from_slice(&buf[..n]);

        while data.len() >= 4 {
            let frame_len = u32::from_le_bytes([data[0], data[1], data[2], data[3]]) as usize;
            if data.len() < 4 + frame_len {
                break;
            }

            // BINARY MEDIA plane first (2026-09-01): one byte decides, the
            // frame is processed as a BORROW of the socket buffer — no
            // to_vec, no JSON, no double-parse. The old shape parsed every
            // 20ms audio frame as JSON TWICE (response-then-event) with four
            // identity strings each; at 50fps/speaker that was the
            // eat-the-cpu-at-the-boundary mistake the airc design forbids.
            if let Some((kind, channel, payload)) =
                continuum_bridge_protocol::parse_media_frame(&data[4..4 + frame_len])
            {
                match tracks.bound.get_mut(&channel) {
                    Some(track) if !takes(track.binding.kind, kind) => {
                        clog_warn!(
                            "🌉 media frame kind {:?} ≠ bound {:?} on ch {} — dropped",
                            kind,
                            track.binding.kind,
                            channel
                        );
                    }
                    Some(PublishedTrack {
                        binding,
                        track_sid,
                        call,
                        block,
                        names,
                    }) => match kind {
                        continuum_bridge_protocol::MediaKind::AudioPcm => {
                            binding.frames += 1;
                            let samples: Vec<i16> = payload
                                .chunks_exact(2)
                                .map(|c| i16::from_le_bytes([c[0], c[1]]))
                                .collect();
                            if let Some(tx) = HUMAN_AUDIO_TX.get() {
                                let saturated = tx
                                    .try_send(HumanAudioChunk {
                                        call_id: binding.call_id.clone(),
                                        user_id: binding.speaker_id.clone(),
                                        samples,
                                    })
                                    .is_err();
                                if saturated && binding.frames % 500 == 1 {
                                    clog_warn!(
                                        "🎤 human-audio forwarder saturated — dropping frames from '{}' to stay current",
                                        binding.speaker_name
                                    );
                                }
                            } else if binding.frames == 1 {
                                clog_warn!(
                                    "🎤 no human-audio forwarder installed — speech from '{}' cannot reach STT",
                                    binding.speaker_name
                                );
                            }
                        }
                        // The header names planes already in the track's mapped block: nothing is copied
                        // or decoded here. A header this build cannot read, or one whose planes are not
                        // inside the block, is refused by name and counted, never shown as a frame.
                        continuum_bridge_protocol::MediaKind::VideoBlock => {
                            let received = std::time::Instant::now();
                            let admitted = block
                                .as_ref()
                                .ok_or_else(|| "the track announced no block".to_string())
                                .and_then(|reader| {
                                    let frame = continuum_frame_block::header::parse_frame(channel, payload)
                                        .map_err(|refused| refused.to_string())?;
                                    reader
                                        .admit(frame, arrival(received))
                                        .map_err(|refused| refused.to_string())
                                });
                            match admitted {
                                Ok(lease) => {
                                    *names = None; // the bridge writes in them: their names have done their work
                                    crate::media::perception_ingest::try_enqueue(
                                        crate::media::perception_ingest::IngestFrame {
                                            received_at_ms: EpochMs::now().millis(),
                                            received,
                                            call_id: *call,
                                            track_sid: track_sid.clone(),
                                            speaker_id: binding.speaker_id.clone(),
                                            update: crate::media::perception_ingest::VideoUpdate::Planes(lease),
                                        },
                                    )
                                }
                                Err(why) => continuum_base::probe!(
                                    class = "live.frame_block.refused",
                                    channel = u64::from(channel),
                                    track_sid = track_sid.as_ref(),
                                    why = why.as_str(),
                                    "a video frame's header was refused"
                                ),
                            }
                        }
                        // The note names an entry already in the publication's luma ring: indexed, never read
                        // or copied here.
                        continuum_bridge_protocol::MediaKind::VideoLuma => {
                            let noted = continuum_frame_block::header::parse_luma_note(channel, payload).map(|note| {
                                block.as_ref().is_some_and(|block| {
                                    crate::media::luma_ring::rings().note(
                                        &crate::media::rings::Publication { activity: *call, channel: track_sid.clone() },
                                        block.opening(),
                                        note,
                                    )
                                })
                            });
                            if matches!(noted, Ok(true)) {
                                *names = None;
                            } else {
                                continuum_base::probe!(
                                    class = "live.luma_ring.note_dropped",
                                    channel = u64::from(channel),
                                    track_sid = track_sid.as_ref(),
                                    unreadable = noted.is_err(),
                                    "a luma note was dropped: unreadable, or its publication has no ring mapped"
                                );
                            }
                        }
                        continuum_bridge_protocol::MediaKind::VideoRgba
                        | continuum_bridge_protocol::MediaKind::VideoBlockRelease
                        | continuum_bridge_protocol::MediaKind::VideoBlockAnswer => {} // never reached: `takes` refused them above
                    },
                    None => {
                        clog_warn!("🌉 media frame on unbound in-channel {channel} — dropped");
                    }
                }
                data.drain(..4 + frame_len);
                continue;
            }

            let frame_data = data[4..4 + frame_len].to_vec();
            data.drain(..4 + frame_len);

            let (json_bytes, binary) = continuum_bridge_protocol::decode_frame(&frame_data);

            // Try as BridgeResponse first (has request_id)
            if let Ok(response) = serde_json::from_slice::<BridgeResponse>(json_bytes) {
                let mut map = connection.pending.lock();
                if let Some(req) = map.remove(&response.request_id) {
                    let mut resp = req.response.lock();
                    *resp = Some(response);
                    req.signal.notify_one();
                    connection.answered.store(true, Ordering::Release);
                }
                continue;
            }

            // Try as BridgeEvent (pushed from bridge)
            if let Ok(event) = serde_json::from_slice::<BridgeEvent>(json_bytes) {
                handle_bridge_event(event, binary, &mut audio_processors, &mut tracks);
            }
        }
    }
    super::playout::say(VoiceHeard::BridgeGone);
}

/// One human speaker's PCM chunk (16k mono i16, the core-wide audio contract),
/// hopping from the bridge reader THREAD into async land where the CallServer
/// lives. Bounded; a saturated channel drops frames (stay-current rule).
pub struct HumanAudioChunk {
    pub call_id: std::sync::Arc<str>,
    pub user_id: std::sync::Arc<str>,
    pub samples: Vec<i16>,
}

/// The installed forwarder for bridge-heard human audio. Filled once at IPC
/// startup (beside the CallManager's construction) by
/// [`install_human_audio_forwarder`]; absent = the reader warns on a speaker's
/// first frame instead of silently eating speech.
pub(super) static HUMAN_AUDIO_TX: std::sync::OnceLock<tokio::sync::mpsc::Sender<HumanAudioChunk>> =
    std::sync::OnceLock::new();

/// The inbound channels the bridge has bound on one connection, and that connection: what the bridge is owed
/// for them goes back on the connection they were announced on, never on a later one.
struct Tracks {
    bound: HashMap<u16, PublishedTrack>,
    owed: Arc<Connection>,
    /// Where a camera's files are claimed.
    regions: crate::media::frame_block::Node,
    /// Where they are named, from this connection's first camera on. With the connection go the names a bridge never took up.
    place: Option<continuum_blocks::Instance>,
    join: fn() -> std::io::Result<continuum_blocks::Instance>,
}

/// Whether a channel bound to `bound` takes a frame of `kind`: its own kind, and a video channel also the notes
/// of its luma ring. A kind the core only sends is taken by no channel.
fn takes(bound: continuum_bridge_protocol::MediaKind, kind: continuum_bridge_protocol::MediaKind) -> bool {
    use continuum_bridge_protocol::MediaKind::{AudioPcm, VideoBlock, VideoLuma};
    matches!((bound, kind), (AudioPcm, AudioPcm) | (VideoBlock, VideoBlock | VideoLuma))
}

/// Who a video track's frames are of.
struct Seen {
    call_id: String,
    speaker_id: String,
    speaker_name: String,
    track_sid: String,
}

/// Why a video track has no files.
#[derive(Debug, thiserror::Error)]
enum Unmade {
    #[error("the call id is not one: {0}")]
    Call(#[from] uuid::Error),
    #[error("a luma ring with a zero dimension or no slots")]
    Ring,
    #[error("the camera files' place has a name that is not UTF-8, so the bridge cannot be told it")]
    Path,
    #[error("the node's regions could not be reached: {0}")]
    Node(#[from] continuum_kernel::resources::topology::NoNode),
    #[error(transparent)]
    Files(#[from] crate::media::camera_files::Unmade),
}

impl Unmade {
    /// What had no room, when that is why.
    fn short(&self) -> Option<continuum_bridge_protocol::Short> {
        use continuum_blocks::{RegionRefusal::NoRoom, TierKind};
        match self {
            Self::Files(crate::media::camera_files::Unmade::Refused(NoRoom { bytes, tier })) => Some(match tier {
                TierKind::Flash => continuum_bridge_protocol::Short::Drive { bytes: *bytes as u64 },
                TierKind::Vram | TierKind::Unified | TierKind::Ram | TierKind::Pinned => continuum_bridge_protocol::Short::Memory { bytes: *bytes as u64 },
            }),
            Self::Call(_) | Self::Ring | Self::Path | Self::Node(_) | Self::Files(_) => None,
        }
    }
}

impl Tracks {
    /// Make the files a video track wants, bind the track to them and say so. Refused, what it had stands: the track goes
    /// on in its old files with the frames that fit them.
    fn grant(&mut self, channel: u16, seen: Seen, want: continuum_bridge_protocol::BlockWant) {
        let answer = match self.bind(channel, seen, &want) {
            Ok(granted) => granted,
            Err(why) => {
                let short = why.short();
                continuum_base::probe!(
                    class = "live.camera.block_refused",
                    channel = u64::from(channel),
                    want = u64::from(want.want),
                    cause = ?want.opened.cause,
                    slot_len = want.slot_len,
                    slots = u64::from(want.slots),
                    short = ?short,
                    why = %why,
                    "a camera's files were not made: it goes on in those it has, if any, and asks again with a later frame"
                );
                continuum_bridge_protocol::BlockAnswer::Refused { want: want.want, short }
            }
        };
        // wire protocol: control on the bridge socket is JSON. A want that cannot be answered would be waited on for good,
        // so the connection ends, which answers all of it.
        let Ok(payload) = serde_json::to_vec(&answer) else { return self.owed.end() };
        self.owed.queue.owe(MediaFrame::new(continuum_bridge_protocol::MediaKind::VideoBlockAnswer, channel, None, payload, "block-answer"));
    }

    fn bind(&mut self, channel: u16, seen: Seen, want: &continuum_bridge_protocol::BlockWant) -> Result<continuum_bridge_protocol::BlockAnswer, Unmade> {
        use crate::media::camera_files::{self, CameraFiles, Wanted};
        use std::num::NonZeroU16;
        let call = uuid::Uuid::parse_str(&seen.call_id)?;
        let side = |n| NonZeroU16::new(n).ok_or(Unmade::Ring);
        let ring = continuum_frame::LumaGeometry { width: side(want.ring.width)?, height: side(want.ring.height)?, slots: side(want.ring.slots)? };
        let place = match &mut self.place {
            Some(place) => place,
            none => none.insert((self.join)().map_err(camera_files::Unmade::File)?),
        };
        let wanted = Wanted {
            source: continuum_frame::SourceId(u32::from(channel)),
            generation: camera_files::next_generation(),
            slot_len: want.slot_len,
            slots: want.slots,
            ring,
        };
        // A frame's last holder gives it back from wherever it drops; that only enqueues.
        let owed = Arc::clone(&self.owed);
        let released = move |release| {
            let mut payload = Vec::new();
            continuum_frame_block::header::encode_release_into(&mut payload, release);
            owed.queue.owe(MediaFrame::new(continuum_bridge_protocol::MediaKind::VideoBlockRelease, channel, None, payload, "frame-release"));
        };
        let CameraFiles { reader, luma, block, ring, names } = camera_files::make(place, (self.regions)()?.as_ref(), wanted, released)?;
        let told = |path: &std::path::Path| path.to_str().map(str::to_owned).ok_or(Unmade::Path);
        let granted = continuum_bridge_protocol::BlockAnswer::Granted {
            want: want.want,
            files: continuum_bridge_protocol::GrantedFiles {
                generation: wanted.generation.0,
                frames: told(&block.path)?,
                len: block.len,
                luma: told(&ring.path)?,
            },
        };
        continuum_base::probe!(
            class = "live.camera.block_opened",
            call = %call,
            channel = u64::from(channel),
            track_sid = seen.track_sid.as_str(),
            generation = u64::from(wanted.generation.0),
            cause = ?want.opened.cause,
            layout = ?want.opened.layout,
            was = ?want.opened.was,
            slot_len = want.slot_len,
            slots = u64::from(want.slots),
            "a camera's frames have a new block: its first, or a frame that outgrew the last"
        );
        let opened_by = reader.opening();
        let track_sid: std::sync::Arc<str> = seen.track_sid.into();
        // the track's last files, if any, close here, before the ring of its new ones opens
        self.bound.insert(
            channel,
            PublishedTrack {
                call,
                track_sid: Arc::clone(&track_sid),
                binding: InMediaBinding {
                    kind: continuum_bridge_protocol::MediaKind::VideoBlock,
                    call_id: seen.call_id.into(),
                    speaker_id: seen.speaker_id.into(),
                    speaker_name: seen.speaker_name.into(),
                    frames: 0,
                },
                block: Some(reader),
                names: Some(names),
            },
        );
        crate::media::luma_ring::rings().open(
            crate::media::rings::Publication { activity: call, channel: track_sid },
            crate::media::rings::OpenedRing { reader: luma, per_second: want.ring.per_second, opened_by },
        );
        Ok(granted)
    }
}

/// When a frame reached this node, on this process's monotonic clock.
fn arrival(received: std::time::Instant) -> continuum_frame::ArrivalTime {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    let since = received.saturating_duration_since(*START.get_or_init(std::time::Instant::now));
    continuum_frame::ArrivalTime(since.as_micros() as u64) // 2^64 us is 584,000 years of uptime
}

// Loss of the transport tears down every binding through this same path.
struct PublishedTrack {
    call: uuid::Uuid,
    track_sid: std::sync::Arc<str>,
    binding: InMediaBinding,
    /// A video track's mapped block. Leases keep it mapped after the track is gone. Its opening is the track's
    /// one identity: the track's luma ring (`media::luma_ring`) is opened by it, and its close names it.
    block: Option<crate::media::frame_block::Reader>,
    /// The names of its files, until the bridge's first word of them says it has both mapped.
    names: Option<crate::media::camera_files::Names>,
}

impl Drop for PublishedTrack {
    /// A track that mapped a block closes once, by the opening it made: its luma ring here, and through
    /// perception what viewers still show of it. A track can close after the publication's next track opened
    /// (a replaced forwarder, an old connection unwinding): that close ends nothing of the next one's, and
    /// perception, handed what it did to the ring, is the one that says so. A track that mapped no block
    /// showed nothing and opened no ring: it has nothing to close.
    fn drop(&mut self) {
        let Some(block) = &self.block else { return };
        use crate::media::perception_ingest::{try_enqueue, IngestFrame, TrackClosed, VideoUpdate};
        let opening = block.opening();
        let of = crate::media::rings::Publication { activity: self.call, channel: self.track_sid.clone() };
        let luma = crate::media::luma_ring::rings().close(&of, opening);
        try_enqueue(IngestFrame {
            received: std::time::Instant::now(),
            call_id: self.call,
            track_sid: of.channel,
            speaker_id: self.binding.speaker_id.clone(),
            received_at_ms: EpochMs::now().millis(),
            update: VideoUpdate::Closed(TrackClosed { opening, luma }),
        });
    }
}

/// Install the channel the bridge reader forwards human audio through.
pub fn install_human_audio_forwarder(tx: tokio::sync::mpsc::Sender<HumanAudioChunk>) {
    let _ = HUMAN_AUDIO_TX.set(tx);
}

/// Per-speaker audio processing state for the LEGACY JSON AudioFrame arm
/// (kept as wire-compat while older bridges drain; the binary plane's
/// per-channel state lives in [`InMediaBinding`]). track_sid was dropped when
/// the accumulate-into-VAD path moved to the CallServer — routing needs only
/// call + speaker identity.
pub(super) struct AudioProcessor {
    pub(super) call_id: String,
    pub(super) speaker_id: String,
    pub(super) speaker_name: String,
    pub(super) frame_count: u64,
}

impl AudioProcessor {
    pub(super) fn new(call_id: String, speaker_id: String, speaker_name: String) -> Self {
        Self {
            call_id,
            speaker_id,
            speaker_name,
            frame_count: 0,
        }
    }
}

/// Handle a pushed event from the bridge.
fn handle_bridge_event(
    event: BridgeEvent,
    binary: Option<&[u8]>,
    processors: &mut HashMap<String, AudioProcessor>,
    tracks: &mut Tracks,
) {
    match event {
        BridgeEvent::MediaChannelClosed { channel } => {
            tracks.bound.remove(&channel);
        }
        BridgeEvent::BlockWanted { channel, call_id, speaker_id, speaker_name, track_sid, block } => {
            tracks.grant(channel, Seen { call_id, speaker_id, speaker_name, track_sid }, block);
        }
        BridgeEvent::MediaChannelOpened {
            channel,
            kind,
            call_id,
            speaker_id,
            speaker_name,
            track_sid,
        } => {
            let call = match uuid::Uuid::parse_str(&call_id) {
                Ok(call) => call,
                Err(why) => {
                    // A malformed rebind must not route bytes through the previous channel.
                    tracks.bound.remove(&channel);
                    continuum_base::probe!(
                        class = "live.media_channel.rejected",
                        channel = u64::from(channel),
                        track_sid = track_sid.as_str(),
                        why = %why,
                        "a media channel was not bound: its call id is not one"
                    );
                    return;
                }
            };
            // Identity binds once per publication; every subsequent frame
            // on this channel is header + payload only. The Strings arriving
            // here are the LAST per-speaker identity allocations on this path.
            clog_info!(
                "🌉 media in-channel {} bound: {:?} from '{}' in call {}",
                channel,
                kind,
                speaker_name,
                continuum_base::shown_text::shown_text(&call_id)
            );
            tracks.bound.insert(
                channel,
                PublishedTrack {
                    call,
                    block: None,
                    names: None,
                    track_sid: track_sid.into(),
                    binding: InMediaBinding {
                        kind,
                        call_id: call_id.into(),
                        speaker_id: speaker_id.into(),
                        speaker_name: speaker_name.into(),
                        frames: 0,
                    },
                },
            );
        }
        BridgeEvent::AudioFrame {
            call_id,
            speaker_id,
            speaker_name,
            track_sid: _,
            sample_count: _,
        } => {
            // Decode PCM samples from binary payload
            let samples: Vec<i16> = match binary {
                Some(bytes) => bytes
                    .chunks_exact(2)
                    .map(|c| i16::from_le_bytes([c[0], c[1]]))
                    .collect(),
                None => return, // No audio data
            };

            let key = format!("{}:{}", call_id, speaker_id);
            // its first frame is logged just below
            let processor = processors
                .entry(key)
                .or_insert_with(|| AudioProcessor::new(call_id.clone(), speaker_id.clone(), speaker_name.clone()));

            processor.frame_count += 1;
            if processor.frame_count == 1 || processor.frame_count % 3000 == 0 {
                let max_amp = samples.iter().map(|s| s.unsigned_abs()).max();
                clog_info!(
                    "🎤 Audio frame #{} from '{}': {} samples, max_amp={:?}",
                    processor.frame_count,
                    processor.speaker_name,
                    samples.len(),
                    max_amp
                );
            }

            // THE WIRE THAT WAS NEVER RUN (closed 2026-09-01): these frames
            // used to accumulate into perfect VAD-sized chunks and die in a
            // TODO — the bridge heard the first audio frame and citizens never
            // answered speech, because the pipeline simply STOPPED here. Now
            // each frame forwards to the CallServer's existing VAD →
            // speech-end → transcription path (the human's handle + VAD were
            // minted by her WS-control join all along). This loop is a plain
            // thread, so the hop to async land is one bounded channel; a full
            // channel drops the frame (stay current, never backlog — the same
            // rule the transcription semaphore applies downstream).
            if let Some(tx) = HUMAN_AUDIO_TX.get() {
                let chunk = HumanAudioChunk {
                    call_id: processor.call_id.as_str().into(),
                    user_id: processor.speaker_id.as_str().into(),
                    samples,
                };
                if tx.try_send(chunk).is_err() && processor.frame_count % 500 == 1 {
                    clog_warn!(
                        "🎤 human-audio forwarder saturated — dropping frames from '{}' to stay current",
                        processor.speaker_name
                    );
                }
            } else if processor.frame_count == 1 {
                clog_warn!(
                    "🎤 no human-audio forwarder installed — speech from '{}' cannot reach STT",
                    processor.speaker_name
                );
            }
        }
        BridgeEvent::ParticipantJoined {
            call_id,
            identity,
            name,
        } => {
            clog_info!(
                "👤 Bridge: participant joined call {}: {} ({})",
                continuum_base::shown_text::shown_text(&call_id),
                name,
                continuum_base::shown_text::shown_text(&identity)
            );
        }
        BridgeEvent::ParticipantLeft {
            ref call_id,
            ref identity,
        } => {
            clog_info!(
                "👤 Bridge: participant left call {}: {}",
                continuum_base::shown_text::shown_text(&call_id),
                continuum_base::shown_text::shown_text(&identity)
            );
            // Clean up audio processor for this speaker
            let key = format!("{}:{}", call_id, identity);
            processors.remove(&key);
        }
        BridgeEvent::ListenerReady { call_id, join } => {
            tracks.owed.rooms.lock().ready(&call_id, join);
            // Said for a ready too: a call that ended while its join was on its way is owed a leave.
            tracks.owed.changed.say();
        }
        BridgeEvent::RoomDisconnected {
            call_id,
            join,
            end,
            reason,
        } => {
            clog_warn!(
                "🌉 Bridge: room {:?} for call {}: {}",
                end,
                continuum_base::shown_text::shown_text(&call_id),
                reason
            );
            // The end of an earlier room of this call, said after its next one was ready, ends nothing here:
            // the call's processors are hearing the room it has now.
            let ended_its_room = tracks.owed.rooms.lock().ended(&call_id, join, end);
            if ended_its_room {
                // Clean up all processors for this call
                processors.retain(|k, _| !k.starts_with(&format!("{}:", call_id)));
                if matches!(end, RoomEnd::Replaced | RoomEnd::Ended) {
                    continuum_base::probe!(
                        class = "live.rooms.over",
                        call = call_id.as_str(),
                        end = ?end,
                        reason = reason.as_str(),
                        "a listener room ended in a way joining again does not answer: asked for again when its session is registered again"
                    );
                }
                tracks.owed.changed.say();
            }
        }
        BridgeEvent::AgentPlayout { call_id, user_id, playout } => super::playout::say(VoiceHeard::Played { by: Speaking { call: call_id, user: user_id }, playout }),
        _ => {}
    }
}

// =============================================================================
// RMS calculation for mouth weight animation
// =============================================================================
#[cfg(feature = "avatar-3d")]
pub(super) fn calculate_rms_weights(samples: &[i16], sample_rate: u32, window_ms: u32) -> Vec<f32> {
    let window_size = (sample_rate as usize * window_ms as usize) / 1000;
    if window_size == 0 || samples.is_empty() {
        return vec![];
    }
    samples
        .chunks(window_size)
        .map(|chunk| {
            let sum_sq: f64 = chunk.iter().map(|&s| (s as f64) * (s as f64)).sum();
            let rms = (sum_sq / chunk.len() as f64).sqrt();
            // Mouth-open weight from windowed RMS. Divisor is the sensitivity: at
            // /8000 the mouth barely cracked open on normal speech (peak ~0.3), so
            // lip-sync read as near-static. /4000 (2x gain) opens the mouth clearly
            // on loud vowels (→1.0, capped) while quiet syllables stay small — a
            // natural, visible range instead of a subtle flutter.
            (rms / 4000.0).min(1.0) as f32
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use continuum_bridge_protocol::{BlockAnswer, BlockWant, GrantedFiles, MediaKind};

    /// The reader's state over `connection`: its cameras' files under `root`, claimed from pages of RAM.
    fn reading(connection: Arc<Connection>, root: &std::path::Path) -> std::io::Result<Tracks> {
        let (place, _) = continuum_blocks::Instance::join(root, &uuid::Uuid::new_v4().simple().to_string())?;
        Ok(Tracks {
            bound: HashMap::new(),
            owed: connection,
            regions: || Ok(Box::new(continuum_blocks::fixtures::Pages(continuum_blocks::TierKind::Ram))),
            place: Some(place),
            join: || Err(std::io::Error::other("test: its place is given")),
        })
    }

    /// Ask for a block of `slots` slots as want `want` of the camera on channel 7, and what the bridge is answered.
    fn ask((tracks, sent): (&mut Tracks, &Queued), call_id: &str, want: u32, slots: u8) -> Option<BlockAnswer> {
        use continuum_bridge_protocol::{BlockCause, BlockOpening, FrameLayout, LumaRing};
        let layout = FrameLayout { width: 8, height: 8, strides: [8, 4, 4] };
        let wanted = BridgeEvent::BlockWanted {
            channel: 7,
            call_id: call_id.into(),
            speaker_id: "human".into(),
            speaker_name: "Human".into(),
            track_sid: "camera".into(),
            block: BlockWant { want, slot_len: 4096, slots, ring: LumaRing { width: 8, height: 8, slots: 4, per_second: 5 }, opened: BlockOpening { cause: BlockCause::First, layout, was: None } },
        };
        handle_bridge_event(wanted, None, &mut HashMap::new(), tracks);
        let answers: Vec<_> = sent.drain().into_iter().filter(|frame| frame.header[5] == MediaKind::VideoBlockAnswer as u8).collect();
        assert!(answers.len() <= 1, "one answer to one want");
        answers.first().and_then(|frame| serde_json::from_slice(&frame.payload).ok())
    }

    // what this catches: a want nobody answered (the bridge would wait on it for good); a refusal that takes away the files
    // a camera is still writing; a grant for another generation than the one bound; a connection that ends leaving a file.
    #[test]
    fn every_want_is_answered_and_a_refused_one_leaves_the_files_the_camera_has() -> Result<(), Box<dyn std::error::Error>> {
        let root = tempfile::tempdir()?;
        let (connection, sent) = Connection::unconnected();
        let mut tracks = reading(connection, root.path())?;
        let call = uuid::Uuid::from_u128(9).to_string();
        assert!(matches!(ask((&mut tracks, &sent), "not a call", 1, 3), Some(BlockAnswer::Refused { want: 1, short: None, .. })));
        assert!(tracks.bound.is_empty());

        let Some(BlockAnswer::Granted { want: 2, files: GrantedFiles { generation, frames, len, luma } }) = ask((&mut tracks, &sent), &call, 2, 3) else { return Err("a grant".into()) };
        assert_eq!((std::fs::metadata(&frames)?.len(), std::path::Path::new(&luma).exists()), (len, true));
        let opening = |tracks: &Tracks| tracks.bound.get(&7).and_then(|track| track.block.as_ref()).map(|block| block.opening());
        let first = opening(&tracks);
        assert!(first.is_some());

        assert!(matches!(ask((&mut tracks, &sent), &call, 3, 0), Some(BlockAnswer::Refused { want: 3, .. })), "no slots");
        assert_eq!(opening(&tracks), first, "it goes on in the files it has");
        assert!(std::path::Path::new(&frames).exists());

        let Some(BlockAnswer::Granted { want: 4, files: GrantedFiles { generation: next, .. } }) = ask((&mut tracks, &sent), &call, 4, 3) else { return Err("a second grant".into()) };
        assert!(next != generation && opening(&tracks) != first);
        assert!(!std::path::Path::new(&frames).exists(), "the files before it lost their names with their binding");

        let place = tracks.place.as_ref().map(|place| place.dir().to_owned()).ok_or("a place")?;
        assert_eq!(std::fs::read_dir(&place)?.count(), 1);
        drop(tracks); // the connection ended with a grant no bridge took up
        assert_eq!(std::fs::read_dir(&place)?.count(), 0);
        Ok(())
    }

    // what this catches: the bridge's own word about a listener room not reaching what it is owed (a room it
    // lost stays marked as held and is never asked for again), or reaching it with nobody told (asked for
    // only at the next change of something else).
    #[test]
    fn what_a_bridge_says_of_a_listener_room_changes_what_it_is_owed_and_is_said() {
        let (connection, _sent) = Connection::unconnected();
        let said = Arc::new(AtomicU64::new(0));
        let count = Arc::clone(&said);
        let counted = move || {
            count.fetch_add(1, Ordering::Relaxed);
        };
        connection.changed.hear(counted).unwrap();
        let root = tempfile::tempdir().unwrap();
        let mut tracks = reading(Arc::clone(&connection), root.path()).unwrap();
        let mut hear = |event| handle_bridge_event(event, None, &mut HashMap::new(), &mut tracks);
        let wanted: std::collections::HashSet<String> = ["call".to_string()].into();

        let join = continuum_bridge_protocol::ListenerJoin(1);
        hear(BridgeEvent::ListenerReady { call_id: "call".into(), join });
        assert_eq!(connection.rooms.lock().owed(&wanted), vec![]);
        hear(BridgeEvent::RoomDisconnected { call_id: "call".into(), join, end: RoomEnd::Lost, reason: "UnknownReason".into() });
        assert_eq!(connection.rooms.lock().owed(&wanted), vec![Step::Join("call".into())]);
        assert_eq!(said.load(Ordering::Relaxed), 2);
    }
}
