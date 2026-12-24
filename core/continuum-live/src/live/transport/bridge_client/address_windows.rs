/// The bridge's loopback endpoint (it binds the same constant).
pub fn bridge_address() -> Result<String, String> {
    Ok(continuum_bridge_protocol::WINDOWS_BRIDGE_ADDRESS.to_string())
}

/// The stream the bridge is reached over.
pub use std::net::TcpStream as BridgeStream;
