//! LiveKit Bridge — transport adapter between continuum-core and LiveKit WebRTC SFU.
//!
//! This binary contains ALL LiveKit/webrtc-sys code. It is the ONLY process that
//! links webrtc-sys. continuum-core links ort (ONNX Runtime) but NOT webrtc-sys.
//! This eliminates the C++ protobuf symbol conflict that caused runtime deadlocks.
//!
//! Architecture:
//!   continuum-core ←→ [its own socket] ←→ livekit-bridge ←→ [WebRTC] ←→ LiveKit Server
//!
//! The bridge:
//!   - Receives commands from core (join room, speak, publish video, etc.)
//!   - Manages LiveKit room connections for AI persona agents
//!   - Streams audio frames from human participants back to core for VAD/STT
//!   - Publishes TTS audio and avatar video frames from core into LiveKit rooms
//!
//! A core starts its own bridge when a call first needs one, and the bridge connects back and ends with it
//! (`continuum_host::own_helper`). Nobody starts one by hand. `LIVEKIT_URL` names the server.
#![cfg_attr(
    not(test),
    deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)
)]

mod agent;
mod camera;
mod join_refused;
mod listeners;
#[cfg(target_os = "macos")]
mod mac_planes;
mod publication;
mod room_end;
mod frame_probe;
mod server;
mod voice;

use std::env;
use tracing::{info, Level};
use tracing_subscriber::FmtSubscriber;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let subscriber = FmtSubscriber::builder()
        .with_max_level(Level::INFO)
        .with_writer(std::io::stderr)
        .finish();
    tracing::subscriber::set_global_default(subscriber)?;

    // An image or an install is checked by asking its programs their version.
    if matches!(env::args().nth(1).as_deref(), Some("-V" | "--version" | "version")) {
        println!("livekit-bridge {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }

    let livekit_url = env::var("LIVEKIT_URL").unwrap_or_else(|_| "ws://localhost:7880".to_string()); // unwrap_or_else: the address the local media server is started at
    info!("🌉 LiveKit bridge starting; server {livekit_url}");
    let ended = server::run(&livekit_url).await;
    if let Err(why) = &ended {
        tracing::error!("🌉 {why}");
    }
    // Its core is gone. Rooms still open have tasks and native threads of their own; none of them keeps it alive.
    std::process::exit(i32::from(ended.is_err()))
}
