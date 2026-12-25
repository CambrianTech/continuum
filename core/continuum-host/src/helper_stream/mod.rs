//! A blocking stream to a helper process on this machine that serves ONE well-known endpoint (the LiveKit
//! bridge). What differs by OS is only the endpoint: a Unix domain socket file, or a loopback TCP port on
//! Windows, where the helper's runtime has no Unix sockets. [`crate::local_stream`] is the async, path-named
//! endpoint with ownership and reclaim; this is the plain connection to a peer that already listens.

use std::fmt;
use std::io;
use std::path::Path;

#[cfg_attr(unix, path = "unix.rs")]
#[cfg_attr(windows, path = "windows.rs")]
mod os;

/// The connected stream: `Read + Write`, cloneable by `try_clone`.
pub type Stream = os::Stream;

/// Where the helper listens, on each kind of host. Only the one this OS uses is read.
#[derive(Clone, Copy, Debug)]
pub struct Endpoint<'a> {
    /// The socket file, where the OS has Unix sockets.
    pub socket: &'a Path,
    /// `address:port` on the loopback interface, elsewhere.
    pub loopback: &'a str,
}

impl fmt::Display for Endpoint<'_> {
    /// The address this host connects to.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        os::shown(self, f)
    }
}

/// Connect to the helper.
pub fn connect(endpoint: &Endpoint<'_>) -> io::Result<Stream> {
    os::connect(endpoint)
}
