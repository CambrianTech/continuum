//! A document's canonical form: RFC 8785 (JCS) over the values the spec allows. Numbers in the spec are integers
//! ("Rules for every document"), so a fraction or an integer a double cannot hold exactly is refused by name
//! instead of being printed the way JavaScript would.

use std::io::Write;

use serde_json::{Map, Value};

/// The largest magnitude RFC 8785 prints exactly as the integer it is (2^53 - 1).
const EXACT: u64 = (1 << 53) - 1;

/// Why a value has no canonical form under the spec.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum NotCanonical {
    #[error("{0} is not an integer: numbers in the work spec are integers")]
    NotAnInteger(String),
    #[error("{0} is past what a canonical number holds exactly (2^53 - 1)")]
    TooLarge(String),
    #[error("the canonical form could not be written: {0}")]
    Write(String),
}

/// The canonical bytes of `value`: what is hashed for an identity and signed for a proof.
pub fn canonical(value: &Value) -> Result<Vec<u8>, NotCanonical> {
    let mut out = Vec::new();
    write(value, &mut out)?;
    Ok(out)
}

fn write(value: &Value, out: &mut Vec<u8>) -> Result<(), NotCanonical> {
    match value {
        Value::Null => out.extend_from_slice(b"null"),
        Value::Bool(true) => out.extend_from_slice(b"true"),
        Value::Bool(false) => out.extend_from_slice(b"false"),
        Value::Number(number) => {
            let exact = match (number.as_u64(), number.as_i64()) {
                (Some(unsigned), _) => unsigned <= EXACT,
                (None, Some(signed)) => signed.unsigned_abs() <= EXACT,
                (None, None) => return Err(NotCanonical::NotAnInteger(number.to_string())), // cold: a refusal
            };
            if !exact {
                return Err(NotCanonical::TooLarge(number.to_string())); // cold: a refusal
            }
            write!(out, "{number}").map_err(|why| NotCanonical::Write(why.to_string()))?; // cold: a Vec does not fail to write
        }
        // serde_json escapes a string exactly as RFC 8785 section 3.2.2.2 asks: the two-character escapes, lower-case
        // \u00xx for the other control characters, everything else as it is.
        Value::String(text) => serde_json::to_writer(&mut *out, text).map_err(|why| NotCanonical::Write(why.to_string()))?, // cold: a Vec does not fail to write
        Value::Array(items) => {
            out.push(b'[');
            for (at, item) in items.iter().enumerate() {
                if at > 0 {
                    out.push(b',');
                }
                write(item, out)?;
            }
            out.push(b']');
        }
        Value::Object(fields) => write_fields(fields, out)?,
    }
    Ok(())
}

/// RFC 8785 section 3.2.3: members sorted by their names as UTF-16 code units, which differs from byte order only
/// above the basic plane.
fn write_fields(fields: &Map<String, Value>, out: &mut Vec<u8>) -> Result<(), NotCanonical> {
    let mut sorted: Vec<(&String, &Value)> = fields.iter().collect(); // cold: references, once per object of a document being signed or checked
    sorted.sort_by(|a, b| a.0.encode_utf16().cmp(b.0.encode_utf16()));
    out.push(b'{');
    for (at, (name, member)) in sorted.into_iter().enumerate() {
        if at > 0 {
            out.push(b',');
        }
        serde_json::to_writer(&mut *out, name).map_err(|why| NotCanonical::Write(why.to_string()))?; // cold: a Vec does not fail to write
        out.push(b':');
        write(member, out)?;
    }
    out.push(b'}');
    Ok(())
}
