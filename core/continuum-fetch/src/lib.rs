//! Verified fetch: one owner for bringing bytes from a host onto this node.
//!
//! - [`Downloader`]: streams a URL to a temporary file, hashes it as it lands, and places it
//!   only when its sha256 matches; a resumable, verified download. [`RangedFetch`] brings a
//!   large file down as several concurrent ranges, resumable chunk by chunk.
//! - [`rate_limit`]: the host's own rate-limit headers read once (`Retry-After`,
//!   `X-RateLimit-*`), so every caller waits exactly as told.
//!
//! Every crate that fetches depends on this one (card 3154adcc, slice 1b): never a second
//! downloader beside it.

pub mod downloader;
pub mod rate_limit;
pub mod ranged;

pub use downloader::{DownloadError, Downloader, NoopProgress, ProgressSink};
pub use ranged::RangedFetch;
