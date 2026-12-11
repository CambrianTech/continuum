//! A ranged fetch: one large file brought down as several concurrent HTTP Range streams into
//! one preallocated `.part`, resumable chunk by chunk, verified by its sha256 before it is placed.
//!
//! Why ranges: one stream does not fill a link. Measured on BigMama 2026-08-04 pulling a
//! 76 GB model (models/pull's record): 1 connection 0.4 MB/s, 8 connections 2.1 MB/s,
//! 24 connections 1.8 MB/s. The caller chooses the stream count; this owner only carries it.
//!
//! The hash cannot ride the streams (they land out of order), so the finished `.part` is read
//! once in order. Measured on the IntelMac 2026-12-11: a sequential sha256 of the 4.9 GB
//! Qwen4 shard took 19.1 s (~256 MB/s), about 1% of that file's download time at 2.1 MB/s.

use std::fs::{File, OpenOptions};
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;

use futures_util::StreamExt;

use crate::downloader::{file_len, part_path, sha256_file, DownloadError, Downloader, ProgressSink};

/// Bytes per resumable unit. Interrupted streams lose at most one chunk each, so a resume
/// refetches at most `streams` x this (512 MiB at 8 streams); a 28 GB shard is 418 chunks, a
/// 418-byte done map.
#[cfg(not(test))]
const CHUNK: u64 = 64 << 20;
#[cfg(test)]
const CHUNK: u64 = 64 << 10; // the same code on kilobytes: several batches per chunk, as in a real pull
/// Bytes a stream gathers before one positioned write (a few writes per chunk, not one per packet).
#[cfg(not(test))]
const WRITE_BATCH: usize = 4 << 20;
#[cfg(test)]
const WRITE_BATCH: usize = 4 << 10;
/// Progress is told about every this many bytes, summed over the streams.
const PROGRESS_EVERY: u64 = 4 << 20;

/// One ranged fetch: where from, where to, and what the bytes must be.
pub struct RangedFetch<'a> {
    pub url: &'a str,
    pub dest: &'a Path,
    /// The file's size from its listing: the ranges are planned from it before a byte arrives.
    pub size: u64,
    /// Lowercase hex sha256 the finished file must hash to.
    pub sha256: &'a str,
    pub streams: NonZeroUsize,
}

/// `<dest>.part.done`: one byte per chunk, 1 once that chunk is written whole.
fn done_path(dest: &Path) -> PathBuf {
    let mut s = dest.as_os_str().to_os_string();
    s.push(".part.done");
    PathBuf::from(s)
}

fn io_err(path: &Path) -> impl FnOnce(std::io::Error) -> DownloadError + '_ {
    move |source| DownloadError::Io { path: path.to_path_buf(), source }
}

/// What a fetch shares across its streams.
struct Shared<'a> {
    url: &'a str,
    part: Arc<File>,
    part_path: PathBuf,
    done: Arc<File>,
    done_path: PathBuf,
    size: u64,
    queue: Vec<usize>,
    next: AtomicUsize,
    landed: AtomicU64,
    progress: &'a dyn ProgressSink,
}

impl Downloader {
    /// Fetch `req.url` into `req.dest` as `req.streams` concurrent ranges. Idempotent and
    /// resumable: a present `dest` that verifies is a hit with no network; otherwise only the
    /// chunks the done map lacks are fetched. The file is placed only after its sha256 matches;
    /// on a mismatch the partial is discarded so the next attempt starts clean. A server that
    /// answers a range with anything but 206 is refused (`RangeRefused`), never appended blind.
    pub async fn fetch_ranged(&self, req: RangedFetch<'_>, progress: &dyn ProgressSink) -> Result<u64, DownloadError> {
        let expected = req.sha256.to_lowercase();
        if req.dest.exists() && sha256_file(req.dest).await.map_err(io_err(req.dest))? == expected {
            return Ok(file_len(req.dest).await);
        }
        if let Some(parent) = req.dest.parent() {
            tokio::fs::create_dir_all(parent).await.map_err(io_err(parent))?;
        }
        let part_path = part_path(req.dest);
        let done_path = done_path(req.dest);
        let chunks = usize::try_from(req.size.div_ceil(CHUNK)).map_err(|_| DownloadError::Io {
            path: part_path.clone(),
            source: std::io::Error::new(std::io::ErrorKind::InvalidInput, "more chunks than this host can index"),
        })?;
        let Partial { part, done, map } = {
            let (part_path, done_path, size) = (part_path.clone(), done_path.clone(), req.size);
            tokio::task::spawn_blocking(move || open_partial(&part_path, &done_path, size, chunks))
                .await
                .map_err(|e| DownloadError::Io { path: req.dest.to_path_buf(), source: std::io::Error::other(e) })??
        };
        let queue: Vec<usize> = map.iter().enumerate().filter(|(_, d)| **d == 0).map(|(i, _)| i).collect();
        let already: u64 = (0..chunks).filter(|i| map[*i] != 0).map(|i| chunk_len(i, req.size)).sum();
        let workers = req.streams.get().min(queue.len());
        let shared = Shared {
            url: req.url,
            part,
            part_path: part_path.clone(),
            done,
            done_path: done_path.clone(),
            size: req.size,
            queue,
            next: AtomicUsize::new(0),
            landed: AtomicU64::new(already),
            progress,
        };
        futures_util::future::try_join_all((0..workers).map(|_| self.stream(&shared))).await?;
        progress.on_progress(shared.landed.load(Ordering::Relaxed), Some(req.size));
        let part_file = Arc::clone(&shared.part);
        tokio::task::spawn_blocking(move || part_file.sync_all())
            .await
            .map_err(|e| DownloadError::Io { path: part_path.clone(), source: std::io::Error::other(e) })?
            .map_err(io_err(&part_path))?;
        drop(shared);

        let actual = sha256_file(&part_path).await.map_err(io_err(&part_path))?;
        if actual != expected {
            tokio::fs::remove_file(&part_path).await.map_err(io_err(&part_path))?;
            tokio::fs::remove_file(&done_path).await.map_err(io_err(&done_path))?;
            return Err(DownloadError::Checksum { url: req.url.to_string(), expected, actual });
        }
        tokio::fs::rename(&part_path, req.dest).await.map_err(io_err(&part_path))?;
        tokio::fs::remove_file(&done_path).await.map_err(io_err(&done_path))?;
        Ok(req.size)
    }

    /// One stream: takes the next chunk nobody has taken, until none are left.
    async fn stream(&self, s: &Shared<'_>) -> Result<(), DownloadError> {
        loop {
            let taken = s.next.fetch_add(1, Ordering::Relaxed);
            let Some(&chunk) = s.queue.get(taken) else { return Ok(()) };
            self.fetch_chunk(s, chunk).await?;
        }
    }

    async fn fetch_chunk(&self, s: &Shared<'_>, chunk: usize) -> Result<(), DownloadError> {
        let start = chunk as u64 * CHUNK;
        let len = chunk_len(chunk, s.size);
        let http = |source| DownloadError::Http { url: s.url.to_string(), source };
        let resp = self
            .client
            .get(s.url)
            .header(reqwest::header::RANGE, format!("bytes={start}-{}", start + len - 1))
            .send()
            .await
            .and_then(|r| r.error_for_status())
            .map_err(http)?;
        if resp.status() != reqwest::StatusCode::PARTIAL_CONTENT {
            return Err(DownloadError::RangeRefused { url: s.url.to_string(), status: resp.status().as_u16() });
        }
        let mut body = resp.bytes_stream();
        let mut written = 0u64;
        let mut batch: Vec<u8> = Vec::with_capacity(WRITE_BATCH);
        while let Some(bytes) = body.next().await {
            batch.extend_from_slice(&bytes.map_err(http)?);
            if batch.len() >= WRITE_BATCH {
                written += self.write(s, std::mem::take(&mut batch), start + written).await?;
                batch.reserve(WRITE_BATCH);
            }
        }
        if !batch.is_empty() {
            written += self.write(s, batch, start + written).await?;
        }
        if written != len {
            return Err(DownloadError::ShortRange { url: s.url.to_string(), chunk, expected: len, got: written });
        }
        let done = Arc::clone(&s.done);
        let done_path = s.done_path.clone();
        tokio::task::spawn_blocking(move || continuum_host::positioned::write_all_at(&done, &[1], chunk as u64))
            .await
            .map_err(|e| DownloadError::Io { path: done_path.clone(), source: std::io::Error::other(e) })?
            .map_err(io_err(&done_path))
    }

    /// One positioned write off the async workers, then progress for the bytes it placed.
    async fn write(&self, s: &Shared<'_>, bytes: Vec<u8>, at: u64) -> Result<u64, DownloadError> {
        let n = bytes.len() as u64;
        let part = Arc::clone(&s.part);
        tokio::task::spawn_blocking(move || continuum_host::positioned::write_all_at(&part, &bytes, at))
            .await
            .map_err(|e| DownloadError::Io { path: s.part_path.clone(), source: std::io::Error::other(e) })?
            .map_err(io_err(&s.part_path))?;
        let before = s.landed.fetch_add(n, Ordering::Relaxed);
        if before / PROGRESS_EVERY != (before + n) / PROGRESS_EVERY {
            s.progress.on_progress(before + n, Some(s.size));
        }
        Ok(n)
    }
}

fn chunk_len(chunk: usize, size: u64) -> u64 {
    let start = chunk as u64 * CHUNK;
    CHUNK.min(size - start)
}

/// A partial on disk: the preallocated file, its done map, and which chunks the map says landed.
struct Partial {
    part: Arc<File>,
    done: Arc<File>,
    map: Vec<u8>,
}

/// The partial and its done map, sized for this file. A partial of another size, or a done map
/// of another chunk count, belongs to some other file: both start over.
fn open_partial(part_path: &Path, done_path: &Path, size: u64, chunks: usize) -> Result<Partial, DownloadError> {
    let open = |p: &Path| OpenOptions::new().create(true).read(true).write(true).truncate(false).open(p).map_err(io_err(p));
    let part = open(part_path)?;
    let done = open(done_path)?;
    let part_len = part.metadata().map_err(io_err(part_path))?.len();
    let mut map = std::fs::read(done_path).map_err(io_err(done_path))?;
    if part_len != size || map.len() != chunks {
        map = vec![0; chunks];
        done.set_len(0).map_err(io_err(done_path))?;
        continuum_host::positioned::write_all_at(&done, &map, 0).map_err(io_err(done_path))?;
        part.set_len(0).map_err(io_err(part_path))?;
        part.set_len(size).map_err(io_err(part_path))?;
    }
    Ok(Partial { part: Arc::new(part), done: Arc::new(done), map })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU32;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// A local HTTP server that answers Range requests from `body`, counting the ranges served.
    /// `whole` makes it ignore Range and answer 200 with everything (a host without ranges).
    async fn serve(body: Arc<Vec<u8>>, whole: bool) -> (String, Arc<AtomicU32>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("test: bind");
        let url = format!("http://{}/model.gguf", listener.local_addr().expect("test: addr"));
        let served = Arc::new(AtomicU32::new(0));
        let count = Arc::clone(&served);
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                let body = Arc::clone(&body);
                let count = Arc::clone(&count);
                tokio::spawn(async move {
                    let mut req = vec![0u8; 4096];
                    let n = sock.read(&mut req).await.expect("test: read request");
                    let req = String::from_utf8_lossy(&req[..n]).to_lowercase();
                    let range = req.lines().find_map(|l| l.strip_prefix("range: bytes=")).map(|r| {
                        let (a, b) = r.trim().split_once('-').expect("test: a-b");
                        (a.parse::<usize>().expect("test: a"), b.parse::<usize>().expect("test: b"))
                    });
                    let (status, slice) = match range {
                        Some((a, b)) if !whole => ("206 Partial Content", &body[a..=b]),
                        _ => ("200 OK", &body[..]),
                    };
                    count.fetch_add(1, Ordering::Relaxed);
                    let head = format!("HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n", slice.len());
                    sock.write_all(head.as_bytes()).await.expect("test: head");
                    sock.write_all(slice).await.expect("test: body");
                });
            }
        });
        (url, served)
    }

    fn sha256_hex(bytes: &[u8]) -> String {
        use sha2::Digest;
        sha2::Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
    }

    /// 2.5 chunks of bytes that differ at every offset a misplaced write could land on.
    fn body() -> Arc<Vec<u8>> {
        Arc::new((0..(CHUNK as usize * 5 / 2)).map(|i| (i % 251) as u8).collect())
    }

    fn streams(n: usize) -> NonZeroUsize {
        NonZeroUsize::new(n).expect("test: nonzero")
    }

    // what this catches: ranges that land out of order still assemble the exact file, the
    // last short chunk included, and the partial and its done map are gone once it is placed.
    #[tokio::test]
    async fn ranged_streams_assemble_the_exact_file_and_leave_no_partial() {
        let body = body();
        let (url, served) = serve(Arc::clone(&body), false).await;
        let dir = tempfile::tempdir().expect("test: tempdir");
        let dest = dir.path().join("m").join("model.gguf");
        let sha = sha256_hex(&body);
        let req = RangedFetch { url: &url, dest: &dest, size: body.len() as u64, sha256: &sha, streams: streams(3) };
        let got = Downloader::default().fetch_ranged(req, &crate::NoopProgress).await.expect("test: fetch");
        assert_eq!(got, body.len() as u64);
        assert_eq!(std::fs::read(&dest).expect("test: read"), *body);
        assert_eq!(served.load(Ordering::Relaxed), 3, "one range per chunk");
        assert!(!part_path(&dest).exists() && !done_path(&dest).exists());
    }

    // what this catches: a resume fetches only the chunks its done map lacks; a chunk marked
    // done is never asked for again (an interrupted 28 GB pull does not start over).
    #[tokio::test]
    async fn a_resume_fetches_only_the_missing_chunks() {
        let body = body();
        let (url, served) = serve(Arc::clone(&body), false).await;
        let dir = tempfile::tempdir().expect("test: tempdir");
        let dest = dir.path().join("model.gguf");
        let mut partial = body.to_vec();
        partial[CHUNK as usize..].fill(0); // chunk 0 landed before the interruption
        std::fs::write(part_path(&dest), &partial).expect("test: part");
        std::fs::write(done_path(&dest), [1u8, 0, 0]).expect("test: done map");
        let sha = sha256_hex(&body);
        let req = RangedFetch { url: &url, dest: &dest, size: body.len() as u64, sha256: &sha, streams: streams(8) };
        Downloader::default().fetch_ranged(req, &crate::NoopProgress).await.expect("test: resume");
        assert_eq!(served.load(Ordering::Relaxed), 2, "chunks 1 and 2 only");
        assert_eq!(std::fs::read(&dest).expect("test: read"), *body);
    }

    // what this catches: bytes that do not hash to the listing are never placed, and the
    // partial is discarded so the next attempt cannot resume onto bad bytes.
    #[tokio::test]
    async fn a_wrong_hash_places_nothing_and_discards_the_partial() {
        let body = body();
        let (url, _) = serve(Arc::clone(&body), false).await;
        let dir = tempfile::tempdir().expect("test: tempdir");
        let dest = dir.path().join("model.gguf");
        let wrong = sha256_hex(b"some other file");
        let req = RangedFetch { url: &url, dest: &dest, size: body.len() as u64, sha256: &wrong, streams: streams(2) };
        let err = Downloader::default().fetch_ranged(req, &crate::NoopProgress).await.expect_err("test: must refuse");
        assert!(matches!(err, DownloadError::Checksum { .. }), "{err}");
        assert!(!dest.exists() && !part_path(&dest).exists() && !done_path(&dest).exists());
    }

    // what this catches: a host that ignores Range (200 with the whole body) is refused,
    // never written at a chunk's offset as if it were that chunk.
    #[tokio::test]
    async fn a_host_that_ignores_ranges_is_refused() {
        let body = body();
        let (url, _) = serve(Arc::clone(&body), true).await;
        let dir = tempfile::tempdir().expect("test: tempdir");
        let dest = dir.path().join("model.gguf");
        let sha = sha256_hex(&body);
        let req = RangedFetch { url: &url, dest: &dest, size: body.len() as u64, sha256: &sha, streams: streams(2) };
        let err = Downloader::default().fetch_ranged(req, &crate::NoopProgress).await.expect_err("test: must refuse");
        assert!(matches!(err, DownloadError::RangeRefused { status: 200, .. }), "{err}");
        assert!(!dest.exists());
    }
}
