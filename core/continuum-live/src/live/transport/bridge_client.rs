//! Bridge Client — proxies LiveKit operations to livekit-bridge via Unix socket IPC.
//!
//! Drop-in replacement for LiveKitAgentManager. Same public API, but sends commands
//! to the livekit-bridge process over a Unix socket instead of linking webrtc-sys.
//!
//! Bidirectional: sends commands (request/response), receives pushed events
//! (audio frames from human participants for VAD/STT processing).

use continuum_base::time::EpochMs;
use continuum_bridge_protocol::{BridgeCommand, BridgeEvent, BridgeResponse, JoinRefused, RoomEnd};
use std::collections::{HashMap, VecDeque};
use std::io::{Read, Write};
use continuum_host::own_helper::Stream;
use std::sync::atomic::{AtomicU64, Ordering};
use parking_lot::{Condvar, Mutex};
use std::sync::Arc;

use crate::{clog_info, clog_warn};

/// Re-export for compatibility.
pub use continuum_bridge_protocol::{ParticipantMetadata, ParticipantRole, Playout, Utterance};

mod bridge_process;
mod connection;
use connection::{refusal, Connection};
mod listener_rooms;
use listener_rooms::{Changed, Heard};
pub use listener_rooms::{HearerTaken, Refused, Rooms, Step};
mod media_queue;
use media_queue::{MediaQueue, Offer, Queued};
mod one_start;
mod transcription_entry;
pub use transcription_entry::*;
mod live_kit_agent_manager;
pub use live_kit_agent_manager::*;
mod reader_loop;
pub use reader_loop::*;
mod playout;
pub use playout::{mint, say as heard, Mouthing, Speaking, VoiceHeard, PLAYOUT};
use playout::Unheard;
