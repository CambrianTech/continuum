//! A Unix domain socket.

use super::Endpoint;
use std::{fmt, io};

pub type Stream = std::os::unix::net::UnixStream;

pub(super) fn connect(endpoint: &Endpoint<'_>) -> io::Result<Stream> {
    Stream::connect(endpoint.socket)
}

pub(super) fn shown(endpoint: &Endpoint<'_>, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    write!(f, "{}", endpoint.socket.display())
}
