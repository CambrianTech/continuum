//! The `Downloader`: the one way bytes come from a URL onto this node.
//!
//! Two verbs, chosen by what the caller knows, never by an option inside:
//!
//! - [`Downloader::whole`]: the caller knows the file's sha256 and length (a catalog entry). The
//!   bytes land in a [`Partial`], which outlives this process: a fetch killed at 30 of 35 GB asks
//!   next time only for the ranges it never fenced, and the file gets its name only when its
//!   sha256 is the one asked for.
//! - [`Downloader::unpinned`]: the host publishes no digest (an avatar, an archive). One body
//!   into a staging file, placed when the body ended. Nothing is resumed, because without an
//!   identity a kept tail cannot be told from another file's.
//!
//! The network side is async and the file side is not: every write, sync and hash runs in place
//! on the worker that received the bytes, with the runtime told so it moves its other tasks off
//! that worker ([`on_disk`]). No worker is spawned and no chunk is copied; a slow disk holds the
//! stream back.

use std::io::{self, Read, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};

use continuum_host::confine::Dir;
use continuum_host::durable::{Partial, PartialError, PartialIdentity, Staging};
use futures_util::StreamExt;
use sha2::{Digest, Sha256};

#[cfg(test)]
mod tests;

/// How many bytes are written between fences. A fence is one sync of the file and one small
/// record, and it bounds what a kill costs: at most this much is fetched twice. Measured by
/// `a_fence_costs_what_this_says` on IntelMac (x86_64, APFS SSD) 2026-12-24 22:24Z, 256 MiB
/// written: fenced every 8 MiB the disk took 108 MiB/s, below a gigabit link's 119; every 32 MiB
/// 350 MiB/s; every 128 MiB 751 MiB/s. 32 MiB keeps the disk ahead of a 2.5 Gbit link on the
/// slowest disk we run and costs a killed fetch at most 32 MiB.
const FENCE_EVERY: u64 = 32 << 20;

/// How much of a file one hash read holds.
const HASH_BLOCK: usize = 1 << 20;

/// How often progress is reported: every this many bytes.
const PROGRESS_EVERY: u64 = 4 << 20;

#[derive(Debug, thiserror::Error)]
pub enum DownloadError {
    #[error("not a URL: {0}")]
    NotAUrl(#[source] <reqwest::Url as std::str::FromStr>::Err),
    #[error("http error fetching {url}: {source}")]
    Http {
        url: reqwest::Url,
        #[source]
        source: reqwest::Error,
    },
    #[error("i/o error at {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("{name}: {source}")]
    Partial {
        name: PathBuf,
        #[source]
        source: PartialError,
    },
    /// Asked for bytes `start..end`, the host answered with something else (a whole body, another
    /// range, or that range of a file of another length). Writing it would corrupt the file, so
    /// nothing of it is written.
    #[error("{url} was asked for bytes {start}..{end} and answered {status} with another range or none")]
    RangeIgnored { url: reqwest::Url, start: u64, end: u64, status: u16 },
    /// Asked for a whole body with no digest to check it by, the host answered with something
    /// that is not one (a part of it, or no content). Nothing is staged: placed at the name, it
    /// would pass for the file from then on.
    #[error("{url} was asked for its whole body and answered {status}")]
    NotWhole { url: reqwest::Url, status: u16 },
    /// The body ended before the range did. What arrived is kept; the next fetch asks for the rest.
    #[error("{url} ended {missing} bytes short of what was asked for")]
    Short { url: reqwest::Url, missing: u64 },
    /// The body went on past the range asked for.
    #[error("{url} sent more than the {wanted} bytes asked for")]
    Overrun { url: reqwest::Url, wanted: u64 },
    /// File work runs in place on a runtime worker, which a one-thread runtime cannot give up.
    #[error("a fetch needs a multi-thread runtime: its file work runs in place on a worker")]
    OneThread,
}

/// Receives download progress so a fetch is never a blind wait. `total` is None when the host
/// sends no length.
pub trait ProgressSink: Send + Sync {
    fn on_progress(&self, downloaded: u64, total: Option<u64>);
}

/// No feedback, for callers that want none.
pub struct NoopProgress;
impl ProgressSink for NoopProgress {
    fn on_progress(&self, _downloaded: u64, _total: Option<u64>) {}
}

/// A file whose content is known before it is fetched.
pub struct Whole<'a> {
    pub url: &'a str,
    /// The directory it lands in, held open.
    pub dir: &'a Dir,
    /// Its name there, one plain component.
    pub name: &'a Path,
    pub identity: PartialIdentity,
}

/// What a fetch did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fetched {
    /// The file's length on disk.
    pub bytes: u64,
    /// How many of them came over the network in this call: 0 for a file already there.
    pub over_network: u64,
}

/// One verified fetch primitive shared by every artifact source.
#[derive(Default)]
pub struct Downloader {
    client: reqwest::Client,
}

/// How far one fetch has come, as its progress sink is told.
struct Arrived<'a> {
    have: u64,
    reported: u64,
    total: Option<u64>,
    sink: &'a dyn ProgressSink,
}

impl Arrived<'_> {
    fn more(&mut self, bytes: u64) {
        self.have += bytes;
        if self.have - self.reported >= PROGRESS_EVERY {
            self.say();
        }
    }

    fn say(&mut self) {
        self.sink.on_progress(self.have, self.total);
        self.reported = self.have;
    }
}

/// A partial being filled: what was written and does not count yet.
struct Filling {
    partial: Partial,
    unfenced: Option<Range<u64>>,
}

impl Filling {
    /// Write `bytes` at `offset`, fencing every [`FENCE_EVERY`] bytes of an unbroken run.
    fn write(&mut self, offset: u64, bytes: &[u8]) -> Result<(), PartialError> {
        self.partial.write_at(offset, bytes)?;
        let end = offset + bytes.len() as u64;
        let written = match self.unfenced.take() {
            Some(run) if run.end == offset => run.start..end,
            Some(apart) => {
                self.partial.fence(apart)?;
                offset..end
            }
            None => offset..end,
        };
        if written.end - written.start >= FENCE_EVERY {
            return self.partial.fence(written);
        }
        self.unfenced = Some(written);
        Ok(())
    }

    /// Make everything written so far count.
    fn fence(&mut self) -> Result<(), PartialError> {
        match self.unfenced.take() {
            Some(written) => self.partial.fence(written),
            None => Ok(()),
        }
    }
}

/// One pinned file on its way in: where it comes from, where its bytes go, how far it has come.
struct Incoming<'a> {
    url: reqwest::Url,
    length: u64,
    name: &'a Path,
    filling: Filling,
    arrived: Arrived<'a>,
}

impl Incoming<'_> {
    /// Ask for `range` and write its bytes as they arrive. Whatever arrived is fenced before this
    /// returns, on failure too: the next fetch asks only for the rest.
    async fn range(&mut self, client: &reqwest::Client, range: Range<u64>) -> Result<(), DownloadError> {
        let (url, name) = (self.url.clone(), self.name.to_path_buf());
        let http = |source: reqwest::Error| DownloadError::Http { url: url.clone(), source };
        let named = |source: PartialError| DownloadError::Partial { name: name.clone(), source };
        let whole = range == (0..self.length);
        let mut request = client.get(url.as_str());
        if !whole {
            request = request.header(reqwest::header::RANGE, format!("bytes={}-{}", range.start, range.end - 1));
        }
        let response = request.send().await.and_then(reqwest::Response::error_for_status).map_err(http)?;
        answers(&response, &range, self.length)?;

        let mut at = range.start;
        let mut body = response.bytes_stream();
        let mut ended = Ok(());
        while let Some(chunk) = body.next().await {
            let chunk = match chunk {
                Ok(chunk) => chunk,
                Err(source) => {
                    ended = Err(http(source));
                    break;
                }
            };
            let len = chunk.len() as u64;
            if at + len > range.end {
                ended = Err(DownloadError::Overrun { url: url.clone(), wanted: range.end - range.start });
                break;
            }
            on_disk(|| self.filling.write(at, &chunk))?.map_err(named)?;
            at += len;
            self.arrived.more(len);
        }
        on_disk(|| self.filling.fence())?.map_err(named)?;
        ended?;
        match range.end - at {
            0 => Ok(()),
            missing => Err(DownloadError::Short { url, missing }),
        }
    }
}

impl Downloader {
    pub fn new(client: reqwest::Client) -> Self {
        Self { client }
    }

    /// Bring `ask` onto this node, verified. A file already at its name with the asked sha256 is
    /// left alone and nothing is requested. Otherwise only the ranges no earlier life fenced are
    /// asked for, and the file is placed when its sha256 is the identity's; a file of another
    /// content at that name (an older revision) gives way only then.
    pub async fn whole(&self, ask: Whole<'_>, progress: &dyn ProgressSink) -> Result<Fetched, DownloadError> {
        let Whole { url, dir, name, identity } = ask;
        let named = |source: PartialError| DownloadError::Partial { name: name.to_path_buf(), source };
        let io_at = |source: io::Error| DownloadError::Io { path: name.to_path_buf(), source };
        let url = url.parse().map_err(DownloadError::NotAUrl)?;

        if on_disk(|| is_already(dir, name, &identity))?.map_err(io_at)? {
            return Ok(Fetched { bytes: identity.length, over_network: 0 });
        }
        let partial = on_disk(|| Partial::open(dir, identity))?.map_err(named)?;
        let missing = partial.missing();
        let before = identity.length - missing.iter().map(|range| range.end - range.start).sum::<u64>();
        let mut incoming = Incoming {
            url,
            length: identity.length,
            name,
            filling: Filling { partial, unfenced: None },
            arrived: Arrived { have: before, reported: before, total: Some(identity.length), sink: progress },
        };
        incoming.arrived.say();
        for range in missing {
            incoming.range(&self.client, range).await?;
        }

        let Incoming { filling, mut arrived, .. } = incoming;
        // verified, then one rename: a file of another content at the name gives way only to these bytes
        on_disk(|| filling.partial.replace(name))?.map_err(named)?;
        arrived.say();
        Ok(Fetched { bytes: identity.length, over_network: arrived.have - before })
    }

    /// Bring a file the host publishes no digest for to `dest`. A file already there is left
    /// alone (nothing says it is not the one). Otherwise one body into a staging file beside it,
    /// placed over `dest` when the body ended; a body that fails leaves nothing. Only a 200 is a
    /// whole body: any other answer is refused before anything is staged.
    pub async fn unpinned(&self, url: &str, dest: &Path, progress: &dyn ProgressSink) -> Result<u64, DownloadError> {
        let io_at = |source: io::Error| DownloadError::Io { path: dest.to_path_buf(), source };
        let url: reqwest::Url = url.parse().map_err(DownloadError::NotAUrl)?;
        let http = |source: reqwest::Error| DownloadError::Http { url: url.clone(), source };
        if let Ok(there) = tokio::fs::metadata(dest).await {
            return Ok(there.len());
        }
        let (Some(parent), Some(name)) = (dest.parent(), dest.file_name().map(Path::new)) else {
            return Err(io_at(io::Error::new(io::ErrorKind::InvalidInput, "a destination needs a directory and a name")));
        };
        let response = self.client.get(url.as_str()).send().await.and_then(reqwest::Response::error_for_status).map_err(http)?;
        if response.status() != reqwest::StatusCode::OK {
            return Err(DownloadError::NotWhole { url, status: response.status().as_u16() });
        }
        let mut arrived = Arrived { have: 0, reported: 0, total: response.content_length(), sink: progress };
        let mut staging = on_disk(|| Staging::new(&continuum_host::confine::open_root(parent)?))?.map_err(io_at)?;

        let mut body = response.bytes_stream();
        while let Some(chunk) = body.next().await {
            let chunk = chunk.map_err(http)?; // a staging file dropped unplaced is removed
            on_disk(|| staging.file().write_all(&chunk))?.map_err(io_at)?;
            arrived.more(chunk.len() as u64);
        }
        if let Some(missing) = arrived.total.and_then(|total| total.checked_sub(arrived.have)).filter(|missing| *missing > 0) {
            return Err(DownloadError::Short { url, missing });
        }
        on_disk(|| staging.replace(name))?.map_err(io_at)?;
        arrived.say();
        Ok(arrived.have)
    }
}

/// What a `Content-Range: bytes first-last/total` says its body is: that range, of a file of that
/// length when the host states one (`*`: it does not). `None` when the header is absent or says
/// anything else.
fn carried(response: &reqwest::Response) -> Option<(Range<u64>, Option<u64>)> {
    let span = response.headers().get(reqwest::header::CONTENT_RANGE)?.to_str().ok()?.strip_prefix("bytes ")?;
    let (range, total) = span.split_once('/')?;
    let (first, last) = range.split_once('-')?;
    let total = match total {
        "*" => None,
        stated => Some(stated.parse::<u64>().ok()?),
    };
    Some((first.parse::<u64>().ok()?..last.parse::<u64>().ok()?.checked_add(1)?, total))
}

/// Whether the host answered the question asked about a file of `length` bytes. A whole ask is
/// answered 200 by the whole body. Any ask may be answered 206 by exactly the asked range of a
/// file of that length: another start or end would land at the wrong offsets or leave the range
/// short, and another length is another file, known here before its bytes are taken.
fn answers(response: &reqwest::Response, range: &Range<u64>, length: u64) -> Result<(), DownloadError> {
    let status = response.status();
    let asked = || carried(response).is_some_and(|(span, total)| span == *range && total.is_none_or(|total| total == length));
    match status {
        reqwest::StatusCode::OK if *range == (0..length) => Ok(()),
        reqwest::StatusCode::PARTIAL_CONTENT if asked() => Ok(()),
        _ => Err(DownloadError::RangeIgnored { url: response.url().clone(), start: range.start, end: range.end, status: status.as_u16() }),
    }
}

/// Whether `name` in `dir` is already the file `identity` describes.
fn is_already(dir: &Dir, name: &Path, identity: &PartialIdentity) -> io::Result<bool> {
    let mut file = match dir.open(name) {
        Ok(file) => file.into_std(),
        Err(absent) if absent.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(other) => return Err(other),
    };
    if file.metadata()?.len() != identity.length {
        return Ok(false);
    }
    let mut hasher = Sha256::new();
    let mut block = vec![0u8; HASH_BLOCK];
    loop {
        match file.read(&mut block)? {
            0 => break,
            n => hasher.update(&block[..n]),
        }
    }
    Ok(<[u8; 32]>::from(hasher.finalize()) == identity.sha256)
}

/// Run file work in place: the runtime is told this worker is about to block and moves its other
/// tasks off it. Refused on a one-thread runtime, which has no other worker to move them to.
fn on_disk<T>(work: impl FnOnce() -> T) -> Result<T, DownloadError> {
    match tokio::runtime::Handle::try_current().map(|runtime| runtime.runtime_flavor()) {
        Ok(tokio::runtime::RuntimeFlavor::CurrentThread) | Err(_) => Err(DownloadError::OneThread),
        Ok(_) => Ok(tokio::task::block_in_place(work)),
    }
}
