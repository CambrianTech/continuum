//! A checkpoint field that is DERIVED is a cache, never the record: her context view is re-rendered
//! at a new epoch from her working memory, and an act's declared effects only decide whether her
//! view shows it as a repeat. A derived field that no longer decodes (its shape changed in a later
//! build) is dropped like an absent one, with a probe naming its type, and never fails the checkpoint
//! it rides in: on 2026-10-31 a new field on the view's events (#5639) made every resident's
//! checkpoint undecodable and the M5 hosted no one for 32 minutes ("workspace registration failed:
//! missing field `level`"). Nothing old is read here; the stale value is discarded.

use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer};
use serde_json::value::RawValue;

/// A derived field's deserializer: the value when it decodes, else none (and a probe saying which
/// type and why). The value is read as its exact source text first (`RawValue`), never as a
/// `serde_json::Value`: a view's element ids are u128, which a `Value` cannot hold ("number out of
/// range"), so a `Value` intermediate would refuse every valid view (Codex on #5659, executed test).
pub(crate) fn or_none<'de, D: Deserializer<'de>, T: DeserializeOwned>(deserializer: D) -> Result<Option<T>, D::Error> {
    // A binary format (her sealed private part, MessagePack) has no source text, so the field is held
    // whole as a MessagePack value and decoded from its own bytes. It was NOT always written by this
    // build's types: a part sealed before a derived field changed shape refused her whole checkpoint
    // (the M5, 2026-12-15 03:18Z: `HeldTools` gained `listed`, Aiko, Aris and Benchy unseatable for
    // 10 h, "missing field `listed`"). `RawValue` here refused every part (2026-12-01 09:51Z).
    if !deserializer.is_human_readable() {
        let Some(held) = Option::<rmpv::Value>::deserialize(deserializer)? else {
            return Ok(None);
        };
        let mut bytes = Vec::new();
        rmpv::encode::write_value(&mut bytes, &held).map_err(serde::de::Error::custom)?;
        return Ok(match rmp_serde::from_slice::<T>(&bytes) {
            Ok(value) => Some(value),
            Err(error) => dropped::<T>(&error),
        });
    }
    let Some(raw) = Option::<Box<RawValue>>::deserialize(deserializer)? else {
        return Ok(None);
    };
    Ok(match serde_json::from_str::<T>(raw.get()) {
        Ok(value) => Some(value),
        Err(error) => dropped::<T>(&error),
    })
}

/// A derived field that no longer decodes, in either format: named in a probe and dropped.
fn dropped<T>(error: &dyn std::fmt::Display) -> Option<T> {
    continuum_base::probe!(
        class = "persona.checkpoint.derived_dropped",
        derived = std::any::type_name::<T>(),
        error = %error,
        "a checkpoint's derived field no longer decodes (its shape changed); it is a cache, so it is dropped and rebuilt"
    );
    None
}

/// [`or_none`] for a derived field whose absent value is its empty one (her act-time fits): one that
/// no longer decodes is dropped to empty, exactly as a checkpoint written before the field reads.
/// On 2026-12-11 the IntelMac hosted none of its eight residents ("workspace registration failed:
/// missing field `min_x`"): their checkpoints held the fit of another build, and the fit is
/// measured again from her next acts.
pub(crate) fn or_empty<'de, D: Deserializer<'de>, T: DeserializeOwned + Default>(deserializer: D) -> Result<T, D::Error> {
    Ok(match or_none(deserializer)? {
        Some(value) => value,
        None => T::default(),
    })
}

#[cfg(test)]
mod tests {
    #[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
    struct Element {
        id: u128,
    }

    #[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
    struct Holder {
        #[serde(default, deserialize_with = "super::or_none")]
        view: Option<Element>,
    }

    // what this catches: a derived field that decodes only from JSON. Her sealed private part is
    // MessagePack; `RawValue` there refused every part holding her view ("invalid type: newtype
    // struct"), so three residents could not be seated for 3 h (the M5, 2026-12-01 09:51Z).
    #[test]
    fn a_derived_field_round_trips_through_messagepack_and_json() {
        let held = Holder { view: Some(Element { id: u128::MAX }) };
        let packed = rmp_serde::to_vec_named(&held).expect("encodes");
        assert_eq!(rmp_serde::from_slice::<Holder>(&packed).expect("decodes from MessagePack"), held);
        let text = serde_json::to_string(&held).expect("encodes");
        assert_eq!(serde_json::from_str::<Holder>(&text).expect("decodes from JSON"), held);
        assert_eq!(serde_json::from_str::<Holder>(r#"{"view":{"shape":"changed"}}"#).expect("a stale shape"), Holder { view: None });
    }

    // what this catches: a derived field of an older shape inside her MessagePack private part.
    // `HeldTools` gained `listed` and every part sealed before it refused her whole checkpoint
    // ("missing field `listed`"): Aiko, Aris and Benchy unseatable 10 h (the M5, 2026-12-15 03:18Z).
    #[test]
    fn an_older_shape_in_messagepack_drops_the_field_and_keeps_the_rest() {
        #[derive(serde::Serialize)]
        struct OlderElement {
            name: String,
        }
        #[derive(serde::Serialize)]
        struct OlderHolder {
            view: Option<OlderElement>,
            kept: u32,
        }
        #[derive(Debug, PartialEq, serde::Deserialize)]
        struct Current {
            #[serde(default, deserialize_with = "super::or_none")]
            view: Option<Element>,
            kept: u32,
        }
        let older = OlderHolder { view: Some(OlderElement { name: "before".into() }), kept: 7 };
        for packed in [rmp_serde::to_vec_named(&older).expect("encodes"), rmp_serde::to_vec(&older).expect("encodes")] {
            assert_eq!(rmp_serde::from_slice::<Current>(&packed).expect("her checkpoint still decodes"), Current { view: None, kept: 7 });
        }
    }
}
