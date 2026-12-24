//! Verified fetch: one owner for bringing bytes from a host onto this node.
//!
//! - [`Downloader`]: a file whose sha256 and length are known lands in a partial that outlives
//!   the process (a killed fetch resumes at its holes) and is placed only when verified; a file
//!   the host publishes no digest for lands whole or not at all.
//! - [`rate_limit`]: the host's own rate-limit headers read once (`Retry-After`,
//!   `X-RateLimit-*`), so every caller waits exactly as told.
//!
//! Every crate that fetches depends on this one (card 3154adcc, slice 1b): never a second
//! downloader beside it.

pub mod downloader;
pub mod rate_limit;

pub use continuum_host::durable::PartialIdentity;
pub use downloader::{DownloadError, Downloader, Fetched, NoopProgress, ProgressSink, Whole};
