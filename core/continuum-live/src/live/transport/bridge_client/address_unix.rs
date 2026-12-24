/// The bridge's socket, where the launcher binds it (tools/scripts/start-server.sh).
pub fn bridge_address() -> Result<String, String> {
    let socket = continuum_base::home::continuum_home()?.join("sockets").join("livekit-bridge.sock");
    Ok(socket.to_string_lossy().into_owned())
}

/// The stream the bridge is reached over.
pub use std::os::unix::net::UnixStream as BridgeStream;
