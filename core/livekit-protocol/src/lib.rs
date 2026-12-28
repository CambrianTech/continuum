//! IPC protocol between continuum-core and livekit-bridge.
//!
//! Wire format: length-prefixed frames over Unix socket.
//!
//!   [4 bytes: total frame length (u32 LE)]
//!   [JSON header bytes]
//!   [0x00 separator (only if binary payload follows)]
//!   [binary payload bytes]
//!
//! Audio is 16kHz mono i16 PCM — the universal format across VAD, STT, TTS,
//! and LiveKit's AudioFrame. No conversion needed at any boundary.
//!
//! This crate has ZERO heavy dependencies (no ort, no livekit, no webrtc-sys).
//! Both sides depend on it for shared types only.
#![cfg_attr(
    not(test),
    deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)
)]

use serde::{Deserialize, Serialize};

// =============================================================================
// Audio constants (shared between core and bridge)
// =============================================================================

/// Audio sample rate for all voice processing (VAD, STT, TTS, LiveKit).
pub const SAMPLE_RATE: u32 = 16_000;

/// Mono channel count.
pub const CHANNELS: u32 = 1;

/// Samples per 10ms frame (LiveKit's native frame size).
pub const SAMPLES_PER_10MS: u32 = SAMPLE_RATE / 100;

// =============================================================================
// Core → Bridge commands
// =============================================================================

/// Commands sent from continuum-core to livekit-bridge.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum BridgeCommand {
    /// Connect a persona agent to a LiveKit room.
    JoinRoom {
        call_id: String,
        user_id: String,
        display_name: String,
    },

    /// Disconnect a persona agent from a LiveKit room.
    LeaveRoom {
        call_id: String,
        user_id: String,
    },

    /// Remove all agents for a call (call ended).
    LeaveAllAgents {
        call_id: String,
    },

    /// Start STT listener for a call (subscribes to human audio tracks).
    StartListener {
        call_id: String,
    },

    /// Stop STT listener for a call.
    StopListener {
        call_id: String,
    },

    /// Publish a video frame for a persona's avatar.
    /// Binary payload: RGBA pixel data.
    PublishVideoFrame {
        call_id: String,
        user_id: String,
        width: u32,
        height: u32,
    },

    /// Publish transcription subtitle via LiveKit's native API.
    PublishTranscription {
        call_id: String,
        user_id: String,
        text: String,
        track_sid: String,
        r#final: bool,
    },

    /// Add ambient audio source to a call.
    AddAmbient {
        call_id: String,
        source_name: String,
    },

    /// Inject ambient audio samples.
    /// Binary payload: i16 PCM samples (little-endian).
    InjectAmbient {
        call_id: String,
        handle: String,
        sample_count: u32,
    },

    /// Remove ambient audio source.
    RemoveAmbient {
        call_id: String,
        handle: String,
    },

    /// Set cognitive animation state (thinking/speaking/idle).
    SetCognitiveState {
        call_id: String,
        user_id: String,
        state: String,
    },

    /// Request room/participant snapshot for diagnostics.
    SnapshotRoom,
    SnapshotParticipant {
        identity: String,
    },

    /// Bind a CORE-assigned outbound media channel (binary plane, 2026-09-01):
    /// after this, frames for `(call_id, user_id, kind)` arrive as
    /// [`MEDIA_MAGIC`] binary frames on `channel` — identity once, then
    /// streaming. Replaces per-frame `Speak`/`InjectAudio`/`PublishVideoFrame`
    /// JSON envelopes for continuous media.
    OpenMediaOut {
        /// The media plane the core speaks. Absent from a core older than this field.
        #[serde(default)]
        protocol: Option<Protocol>,
        channel: u16,
        kind: MediaKind,
        call_id: String,
        user_id: String,
    },
}

// =============================================================================
// Bridge → Core events
// =============================================================================

/// What the bytes of the media plane mean. The bridge outlives the core it was started with (the 5090, 2026-12-26: one
/// bridge across two core restarts), so each side names this before a channel is bound, and a channel is bound only
/// where both name the same.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Protocol(pub u32);

/// This build's media plane. A changed payload is a new number. 2: an [`MediaKind::AudioPcm`] payload the core sends is an
/// utterance, its id first ([`voice_payload`]). 3: a video track asks for its files and the core makes them ([`BlockWant`]).
/// 4: a voice track that is not a person's asks for its ring ([`VoiceWant`]); the JSON `AudioFrame` event is gone.
pub const PROTOCOL: Protocol = Protocol(4);

/// The two sides do not read the media plane alike.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mismatch {
    /// What the other side names, if it names any.
    pub theirs: Option<Protocol>,
}

impl std::fmt::Display for Mismatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.theirs {
            Some(Protocol(theirs)) => write!(f, "this side speaks media protocol {}, the other {theirs}: the older of core and bridge must be restarted on this build", PROTOCOL.0),
            None => write!(f, "this side speaks media protocol {}, the other is too old to name one: it must be restarted on this build", PROTOCOL.0),
        }
    }
}

/// Whether media may be bound with a side that names `theirs`.
pub fn agrees(theirs: Option<Protocol>) -> Result<(), Mismatch> {
    if theirs == Some(PROTOCOL) { Ok(()) } else { Err(Mismatch { theirs }) }
}

/// What the bridge answers a bound channel with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Opened {
    /// Absent from a bridge older than this field, which binds whatever it is asked to.
    #[serde(default)]
    pub protocol: Option<Protocol>,
}

/// One audio payload the core sends an agent to say. Minted by the core and never used twice, so what is said of it can
/// never be taken for another's, whatever agent or bridge has come and gone since.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Utterance(pub u64);

/// One moment of an agent's voice, as its call hears it. Every utterance sent is answered once with [`Playout::Began`] or
/// [`Playout::Failed`]; one that began can fail after.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Playout {
    /// `utterance` begins to be heard: the room took its first frame.
    Began { utterance: Utterance },
    /// Nothing of hers is queued behind `after`, which is about to end or was not heard.
    Quiet { after: Utterance },
    /// `utterance`, or the rest of it, is not heard.
    Failed { utterance: Utterance, why: String },
}

/// Events sent from livekit-bridge to continuum-core.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum BridgeEvent {
    /// Bind a BRIDGE-assigned inbound media channel (binary plane,
    /// 2026-09-01): after this, `(call_id, track_sid, kind)`'s media arrives
    /// as [`MEDIA_MAGIC`] binary frames on `channel` — identity once, then
    /// streaming. Replaces the per-frame `AudioFrame`/`VideoFrame` JSON
    /// envelopes for continuous media.
    MediaChannelOpened {
        channel: u16,
        kind: MediaKind,
        call_id: String,
        speaker_id: String,
        speaker_name: String,
        track_sid: String,
    },

    /// A video track asks for the files its frames go in: its first ones, or larger ones. The core makes them, binds
    /// the track to `channel` and answers with [`MediaKind::VideoBlockAnswer`]. Until then, and after a refusal, the
    /// track goes on in the files it has, if any, with the frames that fit them.
    BlockWanted {
        channel: u16,
        call_id: String,
        speaker_id: String,
        speaker_name: String,
        track_sid: String,
        block: BlockWant,
    },

    /// A voice track that is not a person's asks for the ring its samples go in. The core makes it, binds the track to
    /// `channel` and answers with [`MediaKind::VoiceAnswer`]. Nothing of the voice is heard until then.
    VoiceWanted {
        channel: u16,
        call_id: String,
        speaker_id: String,
        speaker_name: String,
        track_sid: String,
        voice: VoiceWant,
    },

    /// The bridge has the ring of `want` mapped, and says how its clock lies on the core's: listeners may open the voice.
    VoiceFilled { channel: u16, want: u32, clock: BridgeClock },

    /// Stop accepting frames from this channel and release its publication.
    MediaChannelClosed { channel: u16 },

    /// Human participant connected to the LiveKit room.
    ParticipantJoined {
        call_id: String,
        identity: String,
        name: String,
    },

    /// Human participant disconnected from the LiveKit room.
    ParticipantLeft { call_id: String, identity: String },

    /// What a call hears of an agent's voice, said as it is played.
    AgentPlayout { call_id: String, user_id: String, playout: Playout },

    /// A call's listener is in its room: said when it joins, and again when the core asks for a room the
    /// bridge already holds. `join` is which joining of a room this is.
    ListenerReady { call_id: String, join: ListenerJoin },

    /// A call's listener is out of its room: said once for every room joined, whatever ended it. The bridge
    /// has forgotten that room by the time it says so, so a `StartListener` after this joins anew. `join` is
    /// the room that ended, which is not the call's room now when its next one was joined first. `end` is
    /// what the core acts on; `reason` is the SDK's name for it, for the log only.
    RoomDisconnected { call_id: String, join: ListenerJoin, end: RoomEnd, reason: String },

    /// Ambient audio source created.
    AmbientCreated {
        call_id: String,
        handle: String,
        source_name: String,
    },

    /// Tile resolution changed by browser participant.
    TileResolution {
        call_id: String,
        user_id: String,
        width: u32,
        height: u32,
    },

    /// Room snapshot response.
    RoomSnapshot { json: String },

    /// Participant snapshot response.
    ParticipantSnapshot { json: String },
}

/// A call, as the key of whatever is kept for each call. Its id still travels as text in every command and
/// event here (`call_id: String`); what is kept for each call is keyed by this type, made once where that text
/// is heard, never by the text itself. Card f0e16b3b carries it through the commands and events and gives it
/// its 16 bytes (a call's id is its airc room's).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CallId(String);

impl CallId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<&str> for CallId {
    fn from(heard: &str) -> Self {
        Self(heard.to_owned())
    }
}

/// A call is found by the text it was made from, with nothing allocated to look.
impl std::borrow::Borrow<str> for CallId {
    fn borrow(&self) -> &str {
        &self.0
    }
}

/// Which of a bridge's joins of a listener room this is, counted by that bridge since it started. The end of
/// a call's room can be said after its next room is ready; the number tells that end from the end of the room
/// the call has now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ListenerJoin(pub u64);

/// Why a room connection ended, as the one thing the core decides from it: whether what it wanted of that room
/// is asked for again. The bridge reads the SDK's reason once and says which of these it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoomEnd {
    /// The connection failed and the SDK's own reconnection gave up, or the server said to come back: the room
    /// is joined again while the call is wanted.
    Lost,
    /// The bridge closed it, on the core's `StopListener`.
    Closed,
    /// Another connection joined under this identity and holds it now: joining again would take it back from
    /// a live holder, which would do the same.
    Replaced,
    /// The room, or this participant's place in it, was ended on the server.
    Ended,
}

// =============================================================================
// Bridge responses (for request/response commands)
// =============================================================================

/// Response to a BridgeCommand.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BridgeResponse {
    /// Echoed from the command's request_id.
    pub request_id: u64,
    pub success: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Command-specific response data.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<serde_json::Value>,
    /// Why a `StartListener` did not join, when it did not: what the core acts on. `error` is the same
    /// refusal in words, for its log only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub join_refused: Option<JoinRefused>,
}

/// Why the bridge did not join a call's listener room. The bridge asks its server once for each `StartListener`
/// and says which of these the answer was; whether and when the room is asked for again is the core's, which
/// holds the calls that want one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JoinRefused {
    /// No server answered, or the one that did could not serve. Asked again it may join; `after` is how long
    /// the SDK itself waits on a silent server, so asking sooner than that asks one that had no time to answer.
    Unavailable { after: std::time::Duration },
    /// The server answered and refused this join, or it could not be asked as written (its address, its
    /// token): the same request gets the same answer.
    Rejected,
}

// =============================================================================
// BINARY MEDIA PLANE — handle + stream, never JSON-per-frame (2026-09-01)
// =============================================================================
//
// Continuous media (audio PCM, avatar/video frames — and tomorrow, 3D/game
// state streams) must NEVER pay a JSON envelope per frame. The old shape —
// `{type:"AudioFrame", call_id:"<uuid>", speaker_id:"<uuid>", …}` serialized
// and DOUBLE-parsed 50×/sec/speaker, and `PublishVideoFrame` JSON wrapping
// ~1MB of RGBA 30×/sec/persona — is the handle-less anti-pattern: identity
// restated per frame, parse cost per frame, allocation per frame.
//
// The plane: identity binds ONCE on the control plane (a JSON channel-open
// message), yielding a u16 CHANNEL handle; media then flows as tight binary
// frames. A JSON frame always begins with `{` (0x7B); a media frame begins
// with [`MEDIA_MAGIC`] — one byte disambiguates the planes on the same socket
// with zero scanning.
//
//   [len: u32 LE] [0xB1] [kind: u8] [channel: u16 LE] [payload…]
//     kind 1 = AUDIO_PCM:  payload = i16 LE mono PCM at the core rate (16k)
//     kind 2 = VIDEO_RGBA: payload = [w: u16 LE][h: u16 LE][rgba bytes]
//     kind 3 = VIDEO_BLOCK: payload = a frame's fixed header (continuum-frame-block); its planes are in the mapped block
//     kind 4 = VIDEO_BLOCK_RELEASE: payload = the frame and slot the core gives back (continuum-frame-block)
//     kind 5 = VIDEO_BLOCK_ANSWER: payload = the core's BlockAnswer to a track's want, once per block
//
// Channel id spaces are PER-DIRECTION (each sender assigns its own ids and
// announces the binding), so no negotiation and no races. Receivers hold a
// tiny channel→binding map and touch no strings on the frame path.

/// The files a video track needs: a block of `slots` slots of `slot_len` bytes for whole frames, and beside it a ring of
/// recent low-resolution luma, written a few times a second whether or not a whole frame is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockWant {
    /// Which of the track's wants this is. An answer names it; one to an earlier want is void.
    pub want: u32,
    pub slot_len: u64,
    pub slots: u8,
    pub ring: LumaRing,
    pub opened: BlockOpening,
}

/// The core's answer to a [`BlockWant`], the payload of [`MediaKind::VideoBlockAnswer`]: said once per want, never per frame.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlockAnswer {
    /// The files are made, their room claimed, for this track alone to fill.
    Granted { want: u32, files: GrantedFiles },
    /// Nothing was made. `short` when that is for want of room; the core's `live.camera.block_refused` says any other why.
    Refused { want: u32, short: Option<Short> },
}

/// A block of `len` bytes at `frames` and a ring at `luma`. `generation` is theirs: every frame, note and release carries
/// it. The first of them says the bridge has both mapped, and their names go.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrantedFiles {
    pub generation: u32,
    pub frames: String,
    pub len: u64,
    pub luma: String,
}

/// The ring a voice track needs: spans of at most `span` sample frames, `channels` samples to a frame, `rate` frames a
/// second. How many spans it keeps is the core's to say.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct VoiceWant {
    /// Which of the track's wants this is. An answer names it; one to an earlier want is void.
    pub want: u32,
    pub rate: u32,
    pub channels: u16,
    pub span: u16,
}

/// The core's answer to a [`VoiceWant`], the payload of [`MediaKind::VoiceAnswer`]: said once per want, never per span.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceAnswer {
    /// The ring of `slots` spans is made at `ring`, its room claimed, for this track alone to fill. `generation` is its
    /// own: every note carries it. `at` is the core's media clock, in microseconds, as it answered.
    Granted { want: u32, generation: u32, ring: String, slots: u16, at: u64 },
    Refused { want: u32, why: VoiceRefused },
}

/// Why a voice has no ring.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceRefused {
    /// The core speaks this voice itself: the track is its own, come back from the call, and is not forwarded.
    Local,
    /// Another voice is heard here under this one's name, and stays: this one is not forwarded.
    Taken,
    /// No room. A later want may be granted.
    Short(Short),
    /// The core's `live.voice.ring_refused` says why.
    Unmade,
}

/// The bridge's clock on the core's: `captured` on the bridge's was `arrived` on the core's, give or take `uncertain`,
/// all in microseconds. Measured across one want and its answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct BridgeClock {
    pub captured: u64,
    pub arrived: u64,
    pub uncertain: u64,
}

/// What a refused block had no room in, and how many bytes it asked there.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Short {
    Drive { bytes: u64 },
    Memory { bytes: u64 },
}

/// Why a camera's block was opened, and what the frame that opened it looks like beside the last one written.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockOpening {
    pub cause: BlockCause,
    pub layout: FrameLayout,
    pub was: Option<FrameLayout>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BlockCause {
    /// The track's first frame.
    First,
    /// The core refused the last want, and the track has no block.
    Refused,
    /// A frame does not fit the last one's slots. A frame that fits never opens another, whatever changed about it.
    Outgrown,
}

/// A decoded frame's width, height and bytes from one row to the next of each plane.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrameLayout {
    pub width: u32,
    pub height: u32,
    pub strides: [u32; 3],
}

/// The shape of a video track's ring of recent low-resolution luma: an entry is at most `width` x `height` bytes of Y and
/// says its own size, tight rows, upright and full range; the ring holds `slots` of them and is written about `per_second`
/// times a second, so it spans about `slots / per_second` seconds. The file's length is each side's own layout of this
/// shape (`continuum_frame::LumaLayout`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LumaRing {
    pub width: u16,
    pub height: u16,
    pub slots: u16,
    pub per_second: u8,
}

/// First byte of a binary media frame. JSON frames start with `{` (0x7B).
pub const MEDIA_MAGIC: u8 = 0xB1;

/// Media payload kinds for the binary plane.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaKind {
    AudioPcm = 1,
    VideoRgba = 2,
    /// A frame whose planes the bridge wrote into the track's mapped block (`continuum-frame-block`).
    VideoBlock = 3,
    /// The core's last reader of a block frame is done; its slot may be written again (`continuum-frame-block`).
    VideoBlockRelease = 4,
    /// The core's answer to a video track's [`BlockWant`]: a [`BlockAnswer`], as JSON.
    VideoBlockAnswer = 5,
    /// The bridge wrote one entry of the channel's luma ring: which slot, which capture. No pixels.
    VideoLuma = 6,
    /// The bridge wrote one span of the channel's voice ring: which slot, which sample frames, when. No samples.
    VoiceSpan = 7,
    /// The core's answer to a voice track's [`VoiceWant`]: a [`VoiceAnswer`], as JSON.
    VoiceAnswer = 8,
}

impl MediaKind {
    pub fn from_u8(b: u8) -> Option<Self> {
        match b {
            1 => Some(Self::AudioPcm),
            2 => Some(Self::VideoRgba),
            3 => Some(Self::VideoBlock),
            4 => Some(Self::VideoBlockRelease),
            5 => Some(Self::VideoBlockAnswer),
            6 => Some(Self::VideoLuma),
            7 => Some(Self::VoiceSpan),
            8 => Some(Self::VoiceAnswer),
            _ => None,
        }
    }
}

/// Encode one binary media frame into `buf` (cleared first, capacity reused —
/// the caller keeps one buffer per stream so the frame path allocates nothing
/// once warm).
pub fn encode_media_frame_into(buf: &mut Vec<u8>, kind: MediaKind, channel: u16, payload: &[u8]) {
    buf.clear();
    let total = 1 + 1 + 2 + payload.len();
    buf.reserve(4 + total);
    buf.extend_from_slice(&(total as u32).to_le_bytes());
    buf.push(MEDIA_MAGIC);
    buf.push(kind as u8);
    buf.extend_from_slice(&channel.to_le_bytes());
    buf.extend_from_slice(payload);
}

/// Parse a frame (length prefix already stripped) as a binary media frame.
/// `None` = not a media frame (fall through to the JSON plane).
pub fn parse_media_frame(frame: &[u8]) -> Option<(MediaKind, u16, &[u8])> {
    if frame.len() < 4 || frame[0] != MEDIA_MAGIC {
        return None;
    }
    let kind = MediaKind::from_u8(frame[1])?;
    let channel = u16::from_le_bytes([frame[2], frame[3]]);
    Some((kind, channel, &frame[4..]))
}

/// Prepend a `[w][h]` dimension header to an RGBA video payload.
pub fn encode_video_payload_into(buf: &mut Vec<u8>, width: u16, height: u16, pixels: &[u8]) {
    buf.clear();
    buf.reserve(4 + pixels.len());
    buf.extend_from_slice(&width.to_le_bytes());
    buf.extend_from_slice(&height.to_le_bytes());
    buf.extend_from_slice(pixels);
}

/// An utterance as an [`MediaKind::AudioPcm`] payload: its id, then its samples (i16 PCM, little-endian).
pub fn voice_payload(utterance: Utterance, samples: &[i16]) -> Vec<u8> {
    let mut payload = Vec::with_capacity(size_of::<u64>() + size_of_val(samples));
    payload.extend_from_slice(&utterance.0.to_le_bytes());
    payload.extend(samples.iter().flat_map(|sample| sample.to_le_bytes()));
    payload
}

/// The utterance in an [`MediaKind::AudioPcm`] payload; `None` when it is not one.
pub fn parse_voice_payload(payload: &[u8]) -> Option<(Utterance, Vec<i16>)> {
    let (id, pcm) = payload.split_first_chunk::<8>()?;
    let samples = pcm.chunks_exact(2).map(|sample| i16::from_le_bytes([sample[0], sample[1]])).collect();
    (pcm.len() % 2 == 0).then_some((Utterance(u64::from_le_bytes(*id)), samples))
}

/// Split a video payload into `(width, height, pixels)`.
pub fn parse_video_payload(payload: &[u8]) -> Option<(u16, u16, &[u8])> {
    if payload.len() < 4 {
        return None;
    }
    let w = u16::from_le_bytes([payload[0], payload[1]]);
    let h = u16::from_le_bytes([payload[2], payload[3]]);
    Some((w, h, &payload[4..]))
}

// =============================================================================
// Frame codec — shared between both sides
// =============================================================================

/// Encode a JSON message with optional binary payload into a length-prefixed frame.
pub fn encode_frame(json: &[u8], binary: Option<&[u8]>) -> Vec<u8> {
    let total = if let Some(bin) = binary {
        json.len() + 1 + bin.len() // json + separator + binary
    } else {
        json.len()
    };

    let mut frame = Vec::with_capacity(4 + total);
    frame.extend_from_slice(&(total as u32).to_le_bytes());
    frame.extend_from_slice(json);
    if let Some(bin) = binary {
        frame.push(0x00); // separator
        frame.extend_from_slice(bin);
    }
    frame
}

/// Decode a frame into JSON header bytes and optional binary payload.
/// Input should NOT include the 4-byte length prefix (already stripped by reader).
pub fn decode_frame(frame: &[u8]) -> (&[u8], Option<&[u8]>) {
    if let Some(sep) = frame.iter().position(|&b| b == 0x00) {
        (&frame[..sep], Some(&frame[sep + 1..]))
    } else {
        (frame, None)
    }
}

// =============================================================================
// Participant metadata (shared between bridge and browser)
// =============================================================================

/// LiveKit participant role — determines audio routing and UI visibility.
/// Serialized as JSON in the LiveKit JWT metadata field.
/// Must match src/shared/LiveKitTypes.ts enum values.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParticipantRole {
    Human,
    AiPersona,
    SttListener,
    Ambient,
}

/// Metadata attached to each LiveKit participant's JWT.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ParticipantMetadata {
    pub role: ParticipantRole,
}

impl ParticipantMetadata {
    pub fn new(role: ParticipantRole) -> Self {
        Self { role }
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    pub fn from_json(json: &str) -> Option<Self> {
        serde_json::from_str(json).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches (Codex on #6600 4f00495780): a core and a bridge of different builds binding a channel, so ids are
    // played as sound, or the first samples of a sentence read as its id, and nothing is ever answered. Both ways round, as
    // the older side's own words read.
    #[test]
    fn a_side_that_does_not_name_this_media_plane_binds_nothing() {
        let open = BridgeCommand::OpenMediaOut { protocol: Some(PROTOCOL), channel: 3, kind: MediaKind::AudioPcm, call_id: "c".into(), user_id: "u".into() };
        let mut words = serde_json::to_value(open).expect("test: this build's words");
        assert!(words.as_object_mut().and_then(|words| words.remove("protocol")).is_some(), "the field an older core does not write");
        let Ok(BridgeCommand::OpenMediaOut { protocol, .. }) = serde_json::from_value(words) else { panic!("test: an older core's words are read") };
        assert_eq!(agrees(protocol), Err(Mismatch { theirs: None }));
        let old_bridge: Opened = serde_json::from_str(r#"{"opened":true}"#).expect("test: an older bridge's answer is read");
        assert_eq!(agrees(old_bridge.protocol), Err(Mismatch { theirs: None }));
        assert_eq!(agrees(Some(Protocol(PROTOCOL.0 + 1))), Err(Mismatch { theirs: Some(Protocol(PROTOCOL.0 + 1)) }));
        let same: Opened = serde_json::from_value(serde_json::json!(Opened { protocol: Some(PROTOCOL) })).expect("test: this build's answer is read");
        assert_eq!(agrees(same.protocol), Ok(()));
    }

    // what this catches: an utterance that reads back as another's, a sample lost or swapped, or half a sample taken.
    #[test]
    fn an_utterance_reads_back_as_it_was_sent() {
        let (id, samples) = (Utterance(u64::MAX - 1), [0, -1, i16::MAX, i16::MIN]);
        let payload = voice_payload(id, &samples);
        assert_eq!(parse_voice_payload(&payload), Some((id, samples.to_vec())));
        assert_eq!(parse_voice_payload(&payload[..payload.len() - 1]), None);
        assert_eq!(parse_voice_payload(&payload[..7]), None);
    }

    // what this catches: a `CallId` that hashes or compares differently from the text it was made from (a
    // second field, a hand-written `Hash`), so a map of calls looked up by a command's `call_id` finds nothing
    // and every call's room reads as never joined.
    #[test]
    fn a_call_is_found_by_the_text_it_was_made_from() {
        let kept = std::collections::HashMap::from([(CallId::from("a call"), 1)]);
        assert_eq!((kept.get("a call"), kept.get("another")), (Some(&1), None));
        assert_eq!(CallId::from("a call").as_str(), "a call");
    }

    #[test]
    fn test_frame_roundtrip_json_only() {
        let json = b"{\"type\":\"JoinRoom\"}";
        let frame = encode_frame(json, None);
        assert_eq!(frame.len(), 4 + json.len());

        let len = u32::from_le_bytes(frame[0..4].try_into().unwrap()) as usize;
        let (decoded_json, decoded_bin) = decode_frame(&frame[4..4 + len]);
        assert_eq!(decoded_json, json);
        assert!(decoded_bin.is_none());
    }

    #[test]
    fn test_frame_roundtrip_with_binary() {
        let json = b"{\"type\":\"Speak\"}";
        let audio: Vec<u8> = vec![0x01, 0x02, 0x03, 0x04];
        let frame = encode_frame(json, Some(&audio));

        let len = u32::from_le_bytes(frame[0..4].try_into().unwrap()) as usize;
        let (decoded_json, decoded_bin) = decode_frame(&frame[4..4 + len]);
        assert_eq!(decoded_json, json);
        assert_eq!(decoded_bin.unwrap(), &audio[..]);
    }

    #[test]
    fn media_frame_roundtrip_and_json_disambiguation() {
        // what this catches: the binary media plane and the JSON plane share
        // one socket — a media frame must round-trip losslessly AND a JSON
        // frame must NEVER parse as media (0xB1 vs '{' is the whole contract).
        let mut buf = Vec::new();
        let pcm: Vec<u8> = (0u16..320).flat_map(|s| s.to_le_bytes()).collect();
        encode_media_frame_into(&mut buf, MediaKind::AudioPcm, 7, &pcm);
        let len = u32::from_le_bytes(buf[0..4].try_into().unwrap()) as usize;
        let (kind, channel, payload) = parse_media_frame(&buf[4..4 + len]).unwrap();
        assert_eq!(kind, MediaKind::AudioPcm);
        assert_eq!(channel, 7);
        assert_eq!(payload, &pcm[..]);

        // JSON frames fall through to the JSON plane.
        assert!(parse_media_frame(b"{\"type\":\"Speak\"}").is_none());
        // Unknown kind byte refuses rather than mis-routing.
        let mut bogus = buf[4..4 + len].to_vec();
        bogus[1] = 99;
        assert!(parse_media_frame(&bogus).is_none());

        // Video payload dims survive the [w][h] header round-trip.
        let mut vbuf = Vec::new();
        encode_video_payload_into(&mut vbuf, 640, 360, &[9, 8, 7]);
        let (w, h, px) = parse_video_payload(&vbuf).unwrap();
        assert_eq!((w, h, px), (640, 360, &[9u8, 8, 7][..]));
    }

    #[test]
    fn test_participant_metadata_serde() {
        let meta = ParticipantMetadata::new(ParticipantRole::AiPersona);
        let json = meta.to_json();
        assert!(json.contains("ai_persona"));
        let roundtrip = ParticipantMetadata::from_json(&json).unwrap();
        assert_eq!(roundtrip.role, ParticipantRole::AiPersona);
    }
}
