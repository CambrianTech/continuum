//! The describe contract: what one describe request may hold beside its image. The sidecar's window is the
//! projector's own image bound plus this, so a request inside the contract always fits the lane it is served on,
//! and the describe verb refuses one outside it rather than letting the lane overflow.

/// The reply a describe asks for when its caller names no length: a concise description.
pub const DESCRIBE_REPLY_TOKENS: u32 = 500;

/// The text one describe may hold: its prompt's bytes plus its reply's tokens (a token is at least one byte, so a
/// prompt's bytes bound its tokens). The longest description a caller asks for today (4000 characters, 1000 tokens:
/// vision_describe's allowance regression) plus a prompt of up to a KiB.
pub const DESCRIBE_TEXT_TOKENS: u32 = 2048;

/// The chat template's own tokens around one user turn with an image (role and image markers), held apart from the
/// request's text so a request at the contract's edge still fits. Not yet measured per template: card it when a
/// template's turn is read off a live describe.
pub const DESCRIBE_TEMPLATE_TOKENS: u32 = 64;

/// A describe request's text beyond the contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("a describe's prompt ({prompt_bytes} bytes) and reply ({reply_tokens} tokens) exceed its {DESCRIBE_TEXT_TOKENS}-token contract")]
pub struct BeyondContract {
    pub prompt_bytes: usize,
    pub reply_tokens: u32,
}

/// Does a describe of `prompt` answered in at most `reply_tokens` fit the contract?
pub fn within(prompt: &str, reply_tokens: u32) -> Result<(), BeyondContract> {
    let contract = DESCRIBE_TEXT_TOKENS as usize; // u32 widens into usize on every target we build
    if prompt.len().saturating_add(reply_tokens as usize) <= contract {
        Ok(())
    } else {
        Err(BeyondContract { prompt_bytes: prompt.len(), reply_tokens })
    }
}

/// The window a sidecar serves one describe in, given its projector's most tokens for one image.
pub fn window(image_max_tokens: std::num::NonZeroU32) -> std::num::NonZeroU32 {
    image_max_tokens.saturating_add(DESCRIBE_TEXT_TOKENS + DESCRIBE_TEMPLATE_TOKENS)
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: the default describe (its built prompt, the default reply) refused by its own contract
    #[test]
    fn the_default_describe_fits() {
        assert_eq!(within("Describe this image concisely. List the main objects you see. Note the dominant colors. Read any text visible in the image.", DESCRIBE_REPLY_TOKENS), Ok(()));
        assert_eq!(within("Describe this image.", 1000), Ok(()), "the longest description a caller names today");
        assert!(within(&"x".repeat(1600), DESCRIBE_REPLY_TOKENS).is_err());
    }
}
