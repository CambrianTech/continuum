//! Where the bridge listens: a socket under the continuum home on Unix, a loopback port on Windows (which has
//! no Unix sockets the bridge's runtime can use). The one place this client's OS difference lives.

#[cfg_attr(unix, path = "address_unix.rs")]
#[cfg_attr(windows, path = "address_windows.rs")]
mod os;

pub(super) use os::{bridge_address, BridgeStream};
