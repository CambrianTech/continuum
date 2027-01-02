//! A time as the spec writes one: UTC to the second, `2026-12-16T09:00:00Z`, and no other spelling.

use serde::Deserialize;

/// The bytes of one time: `YYYY-MM-DDTHH:MM:SSZ`.
type Spelled = [u8; 20];
/// Where the digits are not: the separators of `YYYY-MM-DDTHH:MM:SSZ`.
const MARKS: [(usize, u8); 6] = [(4, b'-'), (7, b'-'), (10, b'T'), (13, b':'), (16, b':'), (19, b'Z')];

/// One spelling per instant, so two times compare as their bytes do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Time(Spelled);

impl Time {
    pub fn read(text: &str) -> Option<Self> {
        let (bytes, []) = text.as_bytes().split_first_chunk::<{ size_of::<Spelled>() }>()? else { return None };
        let spelled = bytes.iter().enumerate().all(|(at, byte)| match MARKS.iter().find(|(mark, _)| *mark == at) {
            Some((_, mark)) => byte == mark,
            None => byte.is_ascii_digit(),
        });
        spelled.then_some(Self(*bytes))
    }
}

impl std::fmt::Display for Time {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // only ASCII digits and marks are ever stored: `read` is the one constructor
        self.0.iter().try_for_each(|byte| std::fmt::Write::write_char(f, char::from(*byte)))
    }
}

impl<'de> Deserialize<'de> for Time {
    fn deserialize<D: serde::Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        let text = std::borrow::Cow::<str>::deserialize(from)?;
        Time::read(&text).ok_or_else(|| serde::de::Error::custom("not a time as the spec writes one"))
    }
}
