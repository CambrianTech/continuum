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

/// The length of the command's JSON, before it.
const LENGTH: usize = 4;

impl Carrying {
    /// A command alone is the JSON body it has always been; with bytes it is binary: a length, the command, the bytes.
    pub fn into_body(self) -> Result<Body, NotACommand> {
        if self.beside.is_empty() {
            return serde_json::to_value(&self.request).map(Body::Json).map_err(why); // BOUNDARY: the airc wire, a command's request body
        }
        let command = serde_json::to_vec(&self.request).map_err(why)?; // BOUNDARY: the airc wire, a command's request body
        let length = u32::try_from(command.len()).map_err(why)?;
        let mut bytes = Vec::with_capacity(LENGTH + command.len() + self.beside.len());
        bytes.extend_from_slice(&length.to_le_bytes());
        bytes.extend_from_slice(&command);
        bytes.extend_from_slice(&self.beside);
        Ok(Body::Binary(bytes))
    }

    pub fn from_body(body: &Body) -> Result<Self, NotACommand> {
        let bytes = match body {
            Body::Json(value) => {
                return serde::Deserialize::deserialize(value).map(|request| Self { request, beside: Vec::new() }).map_err(why);
            }
            Body::Binary(bytes) => bytes,
        };
        let short = || why("it ends early");
        let (length, rest) = bytes.split_first_chunk::<LENGTH>().ok_or_else(short)?;
        let length = usize::try_from(u32::from_le_bytes(*length)).map_err(why)?;
        let (command, beside) = rest.split_at_checked(length).ok_or_else(short)?;
        let request = serde_json::from_slice(command).map_err(why)?; // BOUNDARY: the airc wire, a command's request body
        Ok(Self { request, beside: beside.to_vec() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: a command and its bytes parted or mixed; a plain command no longer the JSON an older node
    // reads; and a body cut short read past its end.
    #[test]
    fn a_command_and_the_bytes_beside_it_arrive_together_or_not_at_all() {
        let request = AircCommandRequest::new("ai/generate".into(), "peer".into(), None, serde_json::json!({ "request": "look" }));
        let plain = Carrying { request: request.clone(), beside: Vec::new() };
        let body = plain.clone().into_body().expect("test: it encodes");
        assert_eq!(body, Body::Json(serde_json::to_value(&request).expect("test: it encodes")));
        assert_eq!(Carrying::from_body(&body), Ok(plain));

        let seeing = Carrying { request, beside: vec![0, 123, 255] };
        let body = seeing.clone().into_body().expect("test: it encodes");
        assert_eq!(Carrying::from_body(&body).as_ref(), Ok(&seeing));
        let Body::Binary(bytes) = body else { panic!("test: bytes make it binary") };
        for cut in 0..bytes.len() - seeing.beside.len() {
            assert!(Carrying::from_body(&Body::Binary(bytes[..cut].to_vec())).is_err(), "{cut} bytes were a command");
        }
    }
}
