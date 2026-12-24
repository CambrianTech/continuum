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
//! The network side is async; every write, sync and hash runs on a blocking thread that receives
//! the body's chunks as they arrived (by handle, never copied), so a slow disk holds the stream
//! back and never the runtime.

use std::io::{self, Read, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};

use bytes::Bytes;
use continuum_host::confine::Dir;
use continuum_host::durable::{Partial, PartialError, PartialIdentity, Staging};
use futures_util::StreamExt;
use sha2::{Digest, Sha256};
use tokio::sync::mpsc;

#[cfg(test)]
mod tests;

/// How many bytes are written between fences. A fence is one sync of the file and one small
/// record, and it bounds what a kill costs: at most this much is fetched twice. Measured by
/// `a_fence_costs_what_this_says` on IntelMac (x86_64, APFS SSD) 2026-12-24 22:24Z, 256 MiB
/// written: fenced every 8 MiB the disk took 108 MiB/s, below a gigabit link's 119; every 32 MiB
/// 350 MiB/s; every 128 MiB 751 MiB/s. 32 MiB keeps the disk ahead of a 2.5 Gbit link on the
/// slowest disk we run and costs a killed fetch at most 32 MiB.
const FENCE_EVERY: u64 = 32 << 20;

/// How many chunks may wait for the disk before the stream is held back.
const CHUNKS_AHEAD: usize = 8;

/// How much of a file one hash read holds.
const HASH_BLOCK: usize = 1 << 20;

/// How often progress is reported: every this many bytes.
const PROGRESS_EVERY: u64 = 4 << 20;

#[derive(Debug, thiserror::Error)]
pub enum DownloadError {
    #[error("http error fetching {url}: {source}")]
    Http {
        url: String,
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
    /// Asked for bytes `start..end`, the host answered with something else (a whole body, or
    /// another range). Appending it would corrupt the file, so nothing of it is written.
    #[error("{url} was asked for bytes {start}..{end} and answered {status} {answered:?}")]
    RangeIgnored { url: String, start: u64, end: u64, status: u16, answered: Option<String> },
    /// The body ended before the range did. What arrived is kept; the next fetch asks for the rest.
    #[error("{url} ended {missing} bytes short of what was asked for")]
    Short { url: String, missing: u64 },
    /// The body went on past the range asked for.
    #[error("{url} sent more than the {wanted} bytes asked for")]
    Overrun { url: String, wanted: u64 },
    #[error("the disk writer ended without an answer")]
    WriterLost,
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

/// What the network side hands the disk side.
enum Piece {
    At(u64, Bytes),
    /// Everything handed so far is to count.
    Fence,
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

        let (held, at) = (dir.try_clone().map_err(io_at)?, name.to_path_buf());
        if blocking(move || is_already(&held, &at, &identity)).await?.map_err(io_at)? {
            return Ok(Fetched { bytes: identity.length, over_network: 0 });
        }

        let held = dir.try_clone().map_err(io_at)?;
        let partial = blocking(move || Partial::open(&held, identity)).await?.map_err(named)?;
        let missing = partial.missing();
        let before = identity.length - missing.iter().map(|range| range.end - range.start).sum::<u64>();
        let mut arrived = Arrived { have: before, reported: before, total: Some(identity.length), sink: progress };
        arrived.say();

        let (pieces, arriving) = mpsc::channel(CHUNKS_AHEAD);
        let writer = tokio::task::spawn_blocking(move || write_pieces(partial, arriving));
        let mut failed = None;
        for range in missing {
            if let Err(error) = self.range_into(url, range, identity.length, &pieces, &mut arrived).await {
                failed = Some(error);
                break;
            }
        }
        drop(pieces);
        let partial = writer.await.map_err(|_| DownloadError::WriterLost)?.map_err(named)?;
        if let Some(error) = failed {
            return Err(error); // what arrived is fenced: the next call asks for the rest
        }

        let (held, at) = (dir.try_clone().map_err(io_at)?, name.to_path_buf());
        blocking(move || {
            // only now, with every byte fenced: a file of another content at the name gives way
            match held.remove_file(&at) {
                Ok(()) => {}
                Err(absent) if absent.kind() == io::ErrorKind::NotFound => {}
                Err(other) => return Err(PartialError::Io(other)),
            }
            partial.publish(&at)
        })
        .await?
        .map_err(named)?;
        arrived.say();
        Ok(Fetched { bytes: identity.length, over_network: arrived.have - before })
    }

    /// Ask for `range` of a file `length` long and hand its bytes to the disk side as they arrive.
    async fn range_into(
        &self,
        url: &str,
        range: Range<u64>,
        length: u64,
        pieces: &mpsc::Sender<Piece>,
        arrived: &mut Arrived<'_>,
    ) -> Result<(), DownloadError> {
        let http = |source: reqwest::Error| DownloadError::Http { url: url.to_owned(), source };
        let whole = range == (0..length);
        let mut request = self.client.get(url);
        if !whole {
            request = request.header(reqwest::header::RANGE, format!("bytes={}-{}", range.start, range.end - 1));
        }
        let response = request.send().await.and_then(reqwest::Response::error_for_status).map_err(http)?;
        answers(url, &response, &range, whole)?;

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
                ended = Err(DownloadError::Overrun { url: url.to_owned(), wanted: range.end - range.start });
                break;
            }
            if pieces.send(Piece::At(at, chunk)).await.is_err() {
                return Err(DownloadError::WriterLost);
            }
            at += len;
            arrived.more(len);
        }
        if pieces.send(Piece::Fence).await.is_err() {
            return Err(DownloadError::WriterLost);
        }
        ended?;
        match range.end - at {
            0 => Ok(()),
            missing => Err(DownloadError::Short { url: url.to_owned(), missing }),
        }
    }

    /// Bring a file the host publishes no digest for to `dest`. A file already there is left
    /// alone (nothing says it is not the one). Otherwise one body into a staging file beside it,
    /// placed over `dest` when the body ended; a body that fails leaves nothing.
    pub async fn unpinned(&self, url: &str, dest: &Path, progress: &dyn ProgressSink) -> Result<u64, DownloadError> {
        let io_at = |source: io::Error| DownloadError::Io { path: dest.to_path_buf(), source };
        let http = |source: reqwest::Error| DownloadError::Http { url: url.to_owned(), source };
        if let Ok(there) = tokio::fs::metadata(dest).await {
            return Ok(there.len());
        }
        let (Some(parent), Some(name)) = (dest.parent(), dest.file_name().map(PathBuf::from)) else {
            return Err(io_at(io::Error::new(io::ErrorKind::InvalidInput, "a destination needs a directory and a name")));
        };
        let dir = continuum_host::confine::open_root(parent).map_err(io_at)?;
        let response = self.client.get(url).send().await.and_then(reqwest::Response::error_for_status).map_err(http)?;
        let mut arrived = Arrived { have: 0, reported: 0, total: response.content_length(), sink: progress };

        let (chunks, mut arriving) = mpsc::channel::<Bytes>(CHUNKS_AHEAD);
        let writer = tokio::task::spawn_blocking(move || -> io::Result<Staging> {
            let mut staging = Staging::new(&dir)?;
            while let Some(chunk) = arriving.blocking_recv() {
                staging.file().write_all(&chunk)?;
            }
            Ok(staging)
        });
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
            if chunks.send(chunk).await.is_err() {
                break; // the writer failed: its error is read below
            }
            arrived.more(len);
        }
        drop(chunks);
        let staging = writer.await.map_err(|_| DownloadError::WriterLost)?.map_err(io_at)?;
        ended?; // a staging file dropped unplaced is removed
        if let Some(missing) = arrived.total.and_then(|total| total.checked_sub(arrived.have)).filter(|missing| *missing > 0) {
            return Err(DownloadError::Short { url: url.to_owned(), missing });
        }
        blocking(move || staging.replace(&name)).await?.map_err(io_at)?;
        arrived.say();
        Ok(arrived.have)
    }
}

/// Whether the host answered the question asked: a ranged ask is answered 206 with that range's
/// start, a whole ask by a whole body.
fn answers(url: &str, response: &reqwest::Response, range: &Range<u64>, whole: bool) -> Result<(), DownloadError> {
    let status = response.status();
    let answered = response.headers().get(reqwest::header::CONTENT_RANGE).and_then(|value| value.to_str().ok());
    let starts_here = answered
        .and_then(|value| value.strip_prefix("bytes "))
        .and_then(|span| span.split_once('-'))
        .and_then(|(start, _)| start.parse::<u64>().ok())
        == Some(range.start);
    let right = match (whole, status) {
        (true, reqwest::StatusCode::OK) => true,
        (_, reqwest::StatusCode::PARTIAL_CONTENT) => starts_here,
        _ => false,
    };
    if right {
        return Ok(());
    }
    Err(DownloadError::RangeIgnored { url: url.to_owned(), start: range.start, end: range.end, status: status.as_u16(), answered: answered.map(str::to_owned) })
}

/// The disk side of [`Downloader::whole`]: write each piece where it belongs and fence what was
/// written every [`FENCE_EVERY`] bytes and at each [`Piece::Fence`]. Returns the partial when the
/// network side has no more.
fn write_pieces(mut partial: Partial, mut arriving: mpsc::Receiver<Piece>) -> Result<Partial, PartialError> {
    let mut unfenced: Option<Range<u64>> = None;
    while let Some(piece) = arriving.blocking_recv() {
        match piece {
            Piece::At(offset, bytes) => {
                partial.write_at(offset, &bytes)?;
                let end = offset + bytes.len() as u64;
                let written = match unfenced.take() {
                    Some(open) if open.end == offset => open.start..end,
                    Some(apart) => {
                        partial.fence(apart)?;
                        offset..end
                    }
                    None => offset..end,
                };
                if written.end - written.start >= FENCE_EVERY {
                    partial.fence(written)?;
                } else {
                    unfenced = Some(written);
                }
            }
            Piece::Fence => {
                if let Some(written) = unfenced.take() {
                    partial.fence(written)?;
                }
            }
        }
    }
    if let Some(written) = unfenced {
        partial.fence(written)?;
    }
    Ok(partial)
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

/// Run file work off the async threads.
async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Result<T, DownloadError> {
    tokio::task::spawn_blocking(work).await.map_err(|_| DownloadError::WriterLost)
}
