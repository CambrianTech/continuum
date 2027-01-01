//! The engine's host prompt cache, resized live: what a limit change answers (card 494c99f1). The route that speaks
//! it to a server process is serving's (`llama_server/prompt_cache_limit.rs`).

/// What the engine's host prompt cache holds after a limit was applied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PromptCacheLimit {
    /// Bytes the cache holds now, within the new limit.
    pub held_bytes: u64,
    /// Bytes the cache evicted to fit the new limit (0 when raised, or when it already fit).
    pub freed_bytes: u64,
}

/// Why the engine did not apply a prompt-cache limit. Callers branch on the variant; the
/// text is display only.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PromptCacheRefusal {
    /// The engine runs without a host prompt cache: there is nothing to shrink.
    #[error("the engine has no host prompt cache")]
    Disabled,
    /// The engine predates the route (older than fork 9269444f6): it answered 404/405.
    #[error("the engine has no /prompt-cache/limit route (older than fork 9269444f6)")]
    RouteMissing,
    /// The engine named a refusal this core does not know; its word is carried verbatim.
    #[error("the engine refused the prompt-cache limit: {0}")]
    Refused(String),
}
