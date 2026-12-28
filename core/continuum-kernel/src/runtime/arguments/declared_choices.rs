//! A required field that was not sent is refused WITH what it accepts, when the command's own
//! declared params schema says the field is one of a fixed set of words. The decoder knows only
//! the field's name (serde reports a missing field before it ever reaches the field's type); the
//! schema the command's offer is generated from knows the words. One seam for every command
//! ([`super::accepted_shape::decode_accepting`]), never per tool.
//!
//! Why (the M5, 2026-12-26): `work/note` gained a required `after` (`yield` or `continue`). The
//! refusal said "`after` is required. You sent `card_id`, `known`, ... but not `after`." and
//! named no value. One resident sent the same two calls 22 times in 100 minutes, every one
//! refused, and nothing she wrote to her card was saved.
//!
//! Only a field at the root of the arguments is read, and only when every declared choice is a
//! string: anything else keeps the decoder's refusal as it was.

use serde::Deserialize;
use serde_json::Value;

use super::{ArgumentsRefusal, FieldProblem, FieldRefusal, Segment};

/// The words a field accepts, as its schema declares them, in declared order. Never empty.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choices(Vec<String>);

impl Choices {
    pub fn as_slice(&self) -> &[String] {
        &self.0
    }
}

impl std::fmt::Display for Choices {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for (i, choice) in self.0.iter().enumerate() {
            if i > 0 {
                f.write_str(", ")?;
            }
            write!(f, "`{choice}`")?;
        }
        Ok(())
    }
}

/// `refusal`, with a missing root field's declared choices named when `schema` declares them.
pub fn named(schema: &Value, refusal: ArgumentsRefusal) -> ArgumentsRefusal {
    let ArgumentsRefusal::Field(FieldRefusal { path, problem: FieldProblem::Missing { sent, sent_as, choices: None } }) = refusal
    else {
        return refusal;
    };
    let choices = match path.0.as_slice() {
        [Segment::Key(field)] => of_field(schema, field),
        _ => None,
    };
    ArgumentsRefusal::Field(FieldRefusal { path, problem: FieldProblem::Missing { sent, sent_as, choices } })
}

/// The choices `schema` declares for its root property `field`.
fn of_field(schema: &Value, field: &str) -> Option<Choices> {
    of_schema(super::accepted_shape::properties(schema)?.get(field)?, schema, false)
}

/// The parts of one property schema that can declare a set of words.
#[derive(Deserialize)]
struct Declared {
    #[serde(rename = "$ref")]
    reference: Option<String>,
    #[serde(rename = "allOf")]
    all_of: Option<Vec<Value>>,
    #[serde(rename = "const")]
    constant: Option<Value>,
    #[serde(rename = "enum")]
    words: Option<Vec<Value>>,
    #[serde(rename = "oneOf")]
    one_of: Option<Vec<Value>>,
    #[serde(rename = "anyOf")]
    any_of: Option<Vec<Value>>,
}

/// The choices one property schema declares: an `enum` of strings, or a `oneOf`/`anyOf` whose
/// every member is itself a set of string choices (schemars writes a documented variant as its
/// own `{"enum": ["x"]}` or `{"const": "x"}`). Through one `$ref` hop, bare or inside the
/// one-member `allOf` schemars wraps a documented field's reference in. A reference to a
/// reference declares nothing here, so a cycle ends.
fn of_schema(property: &Value, root: &Value, followed_ref: bool) -> Option<Choices> {
    // A schema that is not an object of these parts (`true`) declares no words.
    let Ok(declared) = Declared::deserialize(property) else { return None };
    if let Some(reference) = declared.reference {
        if followed_ref {
            return None;
        }
        return of_schema(super::accepted_shape::referenced(&reference, root)?, root, true);
    }
    if let Some(members) = declared.all_of {
        return match members.as_slice() {
            [only] => of_schema(only, root, followed_ref),
            _ => None,
        };
    }
    if let Some(constant) = declared.constant {
        return words_of(std::iter::once(word(&constant)));
    }
    if let Some(words) = declared.words {
        return words_of(words.iter().map(word));
    }
    let members = declared.one_of.or(declared.any_of)?;
    let mut words = Vec::new();
    for member in &members {
        let Choices(mut of_member) = of_schema(member, root, followed_ref)?;
        words.append(&mut of_member);
    }
    words_of(words.into_iter().map(Some))
}

fn word(value: &Value) -> Option<String> {
    value.as_str().map(str::to_string)
}

/// Every word, or nothing when one member is not a word or there are none.
fn words_of(words: impl Iterator<Item = Option<String>>) -> Option<Choices> {
    let words: Vec<String> = words.collect::<Option<_>>()?;
    if words.is_empty() {
        return None;
    }
    Some(Choices(words))
}
