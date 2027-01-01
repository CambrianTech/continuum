//! A command that brings bytes with it: a camera view a peer is asked to look at. The command stays what it is and
//! the bytes ride beside it in one airc body, so neither can arrive without the other and nothing is parked for a
//! partner that never comes. Bytes are never written inside the JSON.

use airc_core::Body;

use crate::command::AircCommandRequest;

/// A command request, and the bytes beside it (none for most commands).
#[derive(Debug, Clone, PartialEq)]
pub struct Carrying {
    pub request: AircCommandRequest,
    pub beside: Vec<u8>,
}

/// A command as its body holds it: the bytes beside it are read where they arrived.
#[derive(Debug, PartialEq)]
pub struct Carried<'body> {
    pub request: AircCommandRequest,
    pub beside: &'body [u8],
}

/// Why an airc body is not a command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotACommand(String);

impl std::fmt::Display for NotACommand {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "not a command: {}", self.0)
    }
}

impl std::error::Error for NotACommand {}

fn why(error: impl std::fmt::Display) -> NotACommand {
    NotACommand(error.to_string())
}

/// The length of the command's JSON, which ends the body.
const LENGTH: usize = 4;

impl Carrying {
    /// A command alone is the JSON body it has always been; with bytes it is binary: the bytes, the command, its
    /// length. The bytes come first, so the buffer they were written in is the body and nothing copies them.
    pub fn into_body(self) -> Result<Body, NotACommand> {
        if self.beside.is_empty() {
            return serde_json::to_value(&self.request).map(Body::Json).map_err(why); // BOUNDARY: the airc wire, a command's request body
        }
        let command = serde_json::to_vec(&self.request).map_err(why)?; // BOUNDARY: the airc wire, a command's request body
        let length = u32::try_from(command.len()).map_err(why)?;
        let mut bytes = self.beside;
        bytes.extend_from_slice(&command);
        bytes.extend_from_slice(&length.to_le_bytes());
        Ok(Body::Binary(bytes))
    }
}

impl<'body> Carried<'body> {
    pub fn from_body(body: &'body Body) -> Result<Self, NotACommand> {
        let bytes = match body {
            Body::Json(value) => {
                return serde::Deserialize::deserialize(value).map(|request| Self { request, beside: &[] }).map_err(why);
            }
            Body::Binary(bytes) => bytes,
        };
        let short = || why("it ends early");
        let (rest, length) = bytes.split_last_chunk::<LENGTH>().ok_or_else(short)?;
        let length = usize::try_from(u32::from_le_bytes(*length)).map_err(why)?;
        let (beside, command) = rest.len().checked_sub(length).and_then(|at| rest.split_at_checked(at)).ok_or_else(short)?;
        let request = serde_json::from_slice(command).map_err(why)?; // BOUNDARY: the airc wire, a command's request body
        Ok(Self { request, beside })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: a command and its bytes parted or mixed; a plain command no longer the JSON an older node
    // reads; a body cut short read as a command; and the bytes copied on either side of the wire.
    #[test]
    fn a_command_and_the_bytes_beside_it_arrive_together_or_not_at_all() {
        let request = || AircCommandRequest::new("ai/generate".into(), "peer".into(), None, serde_json::json!({ "request": "look" }));
        let body = Carrying { request: request(), beside: Vec::new() }.into_body().expect("test: it encodes");
        assert_eq!(body, Body::Json(serde_json::to_value(request()).expect("test: it encodes")));
        assert_eq!(Carried::from_body(&body), Ok(Carried { request: request(), beside: &[] }));

        let mut beside = Vec::with_capacity(4096);
        beside.extend_from_slice(&[0, 123, 255]);
        let written = beside.as_ptr();
        let body = Carrying { request: request(), beside }.into_body().expect("test: it encodes");
        let Body::Binary(bytes) = &body else { panic!("test: bytes make it binary") };
        assert_eq!(bytes.as_ptr(), written, "the buffer they were written in is the body");
        let carried = Carried::from_body(&body).expect("test: it decodes");
        assert_eq!((carried.request, carried.beside), (request(), &[0, 123, 255][..]));
        assert_eq!(carried.beside.as_ptr(), written, "read where they arrived");
        for cut in 0..bytes.len() {
            assert!(Carried::from_body(&Body::Binary(bytes[..cut].to_vec())).is_err(), "{cut} bytes were a command");
        }
    }
}
