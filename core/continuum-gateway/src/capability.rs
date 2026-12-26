//! Loopback sessions use an issuer scoped to the gateway. No principal table or transcript key.
use axum::http::{HeaderMap, HeaderValue};
use rand::{rngs::OsRng, RngCore};

const LABEL: &str = "x-continuum-session";
const MINT: &str = "x-continuum-session-mint";
const CAP: &str = "x-continuum-session-capability";

pub(crate) struct Issuer([u8; 32]);

use continuum_base::external_session::{ExternalKey, Principal, SessionId};

pub(crate) struct Admission {
    pub session: Option<ExternalKey>,
    minted: Option<HeaderValue>,
}

impl Admission {
    pub fn respond(self, headers: &mut HeaderMap) {
        if let Some(value) = self.minted {
            headers.insert(CAP, value);
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Refused {
    Malformed,
    InvalidCapability,
    Entropy,
}

fn random() -> Result<[u8; 32], Refused> {
    let mut bytes = [0; 32];
    OsRng
        .try_fill_bytes(&mut bytes)
        .map_err(|_| Refused::Entropy)?;
    Ok(bytes)
}

fn single<'a>(headers: &'a HeaderMap, name: &'static str) -> Result<Option<&'a str>, Refused> {
    let mut values = headers.get_all(name).iter();
    let first = values.next();
    if values.next().is_some() {
        return Err(Refused::Malformed);
    }
    first
        .map(|value| value.to_str().map_err(|_| Refused::Malformed))
        .transpose()
}

impl Issuer {
    pub fn new() -> Result<Self, Refused> {
        random().map(Self)
    }

    pub fn admit(&self, headers: &HeaderMap) -> Result<Admission, Refused> {
        let mint = single(headers, MINT)?;
        let existing = single(headers, CAP)?;
        let label = single(headers, LABEL)?.filter(|value| *value != "on");
        if mint.is_none() && existing.is_none() {
            return Ok(Admission {
                session: None,
                minted: None,
            });
        }
        let label = label
            .filter(|v| !v.is_empty() && v.trim() == *v)
            .ok_or(Refused::Malformed)?;
        let (nonce, minted) = match (mint, existing) {
            (Some("1"), None) => {
                let nonce = random()?;
                let tag = blake3::keyed_hash(&self.0, &nonce);
                let value = format!("{}.{}", blake3::Hash::from(nonce).to_hex(), tag.to_hex());
                let mut header = HeaderValue::from_str(&value).map_err(|_| Refused::Malformed)?;
                header.set_sensitive(true);
                (nonce, Some(header))
            }
            (None, Some(value)) => {
                let (id, tag) = value.split_once('.').ok_or(Refused::InvalidCapability)?;
                let nonce = *blake3::Hash::from_hex(id)
                    .map_err(|_| Refused::InvalidCapability)?
                    .as_bytes();
                let supplied =
                    blake3::Hash::from_hex(tag).map_err(|_| Refused::InvalidCapability)?;
                if supplied != blake3::keyed_hash(&self.0, &nonce) {
                    return Err(Refused::InvalidCapability);
                }
                (nonce, None)
            }
            _ => return Err(Refused::Malformed),
        };
        let principal = blake3::derive_key("continuum gateway loopback principal v1", &nonce);
        let label = blake3::derive_key("continuum gateway external label v1", label.as_bytes());
        Ok(Admission {
            session: Some(ExternalKey::of(&Principal::from_digest(principal), &SessionId::from_digest(label))),
            minted,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mint(issuer: &Issuer) -> (HeaderMap, Option<ExternalKey>) {
        let mut headers = HeaderMap::new();
        headers.insert(LABEL, HeaderValue::from_static("job"));
        headers.insert(MINT, HeaderValue::from_static("1"));
        let mut instance = issuer.admit(&headers).expect("mint");
        let key = instance.session.take();
        headers.remove(MINT);
        instance.respond(&mut headers);
        assert!(headers[CAP].is_sensitive());
        (headers, key)
    }

    // what this catches: shared labels or a restarted issuer reviving another caller's context.
    #[test]
    fn identical_labels_do_not_cross_callers_or_issuers() {
        let issuer = Issuer::new().expect("issuer");
        let (mut headers, key) = mint(&issuer);
        assert!(key.is_some());
        assert!(issuer.admit(&headers).expect("continued").session == key);
        assert!(mint(&issuer).1 != key);
        assert!(matches!(
            Issuer::new().expect("restart").admit(&headers),
            Err(Refused::InvalidCapability)
        ));
        headers.insert(LABEL, HeaderValue::from_static("next"));
        assert!(issuer.admit(&headers).expect("second job").session != key);
    }

    // what this catches: an unverified label granting reuse or ambiguous headers choosing a principal.
    #[test]
    fn anonymous_is_one_off_and_conflicting_credentials_are_refused() {
        let issuer = Issuer::new().expect("issuer");
        let mut headers = HeaderMap::new();
        for value in [None, Some("on"), Some("job")] {
            if let Some(value) = value {
                headers.insert(LABEL, HeaderValue::from_static(value));
            }
            assert!(issuer.admit(&headers).expect("anonymous").session.is_none());
        }
        let (mut headers, _) = mint(&issuer);
        headers.insert(MINT, HeaderValue::from_static("1"));
        assert!(matches!(issuer.admit(&headers), Err(Refused::Malformed)));
        headers.remove(MINT);
        headers.append(CAP, HeaderValue::from_static("duplicate"));
        assert!(matches!(issuer.admit(&headers), Err(Refused::Malformed)));
        headers.insert(CAP, HeaderValue::from_static("invalid"));
        assert!(matches!(
            issuer.admit(&headers),
            Err(Refused::InvalidCapability)
        ));
    }
}
