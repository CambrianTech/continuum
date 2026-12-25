//! A loopback TCP port.

use super::Endpoint;
use std::{fmt, io};

pub type Stream = std::net::TcpStream;

pub(super) fn connect(endpoint: &Endpoint<'_>) -> io::Result<Stream> {
    Stream::connect(endpoint.loopback)
}

pub(super) fn shown(endpoint: &Endpoint<'_>, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.write_str(endpoint.loopback)
}
