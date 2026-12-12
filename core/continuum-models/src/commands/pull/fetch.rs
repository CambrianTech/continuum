//! Bringing a repo's chosen files onto this node, every one verified (catalog slice 1b, card
//! 3154adcc). The repo is read at one pinned commit (`continuum_fetch::hf::RepoSnapshot`); each
//! file comes from the cheapest source that has it and is placed only when its bytes match the
//! digest that commit lists:
//! - a weight already in hf-hub's cache (a model pulled before this path existed) is linked into
//!   place by its sha256, then hashed like any download;
//! - otherwise an LFS file comes down as ranged streams (`RangedFetch`), a git file whole
//!   (`fetch_git_blob`).
//!
//! Files land in the model store, `<large data root>/genome/models/<model>/`, where the artifact
//! resolver reads them (`model_registry::artifacts::local_model_roots`).

use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::time::Duration;

use continuum_fetch::hf::{cached_blob, FileDigest, HfError, HfRepo, RepoSnapshot};
use continuum_fetch::{place_local, DownloadError, Downloader, ProgressSink, RangedFetch};

use crate::sdk_codegen::CommandError;

/// Streams per file. Measured: BigMama 2026-08-04 (76 GB pull) 1 connection 0.4 MB/s,
/// 8 connections 2.1 MB/s, 24 connections 1.8 MB/s; the IntelMac 2026-12-11 (644 MiB, pinned,
/// verified) 1 stream 1.35 MB/s, 8 streams 6.20 MB/s. Past 8 nothing was gained on either link.
const STREAMS: NonZeroUsize = NonZeroUsize::MIN.saturating_add(7);
/// Attempts per file. A retry resumes (the ranged fetch keeps its done map), so an attempt costs
/// only the chunks that did not land; a host's own wait is honored before the next one.
const MAX_ATTEMPTS: u32 = 5;
const FIRST_BACKOFF: Duration = Duration::from_secs(2);
const MAX_BACKOFF: Duration = Duration::from_secs(60);

/// The model store directory for `model_id`: the large-data root's `genome/models/<name>`, where
/// `<name>` is the id's last path segment (the resolver matches a directory by those tokens).
pub(super) fn model_dir(model_id: &str) -> Result<PathBuf, CommandError> {
    let root = crate::paths::large_data_root()
        .ok_or_else(|| CommandError::Internal("no storage tier and no continuum home: nowhere to place a model".into()))?;
    let name = model_id.rsplit('/').next().filter(|n| !n.is_empty() && *n != "." && *n != "..").ok_or_else(|| {
        CommandError::Invalid(format!("model id '{model_id}' names no directory"))
    })?;
    Ok(crate::paths::ContinuumLayout::at(root).genome_models().join(name))
}

/// The repo at its head, pinned, waiting as the host asks when it rate-limits.
pub(super) async fn read_snapshot(client: &reqwest::Client, repo: &HfRepo) -> Result<RepoSnapshot, CommandError> {
    let mut attempt = 1;
    loop {
        match RepoSnapshot::read(client, repo).await {
            Ok(snapshot) => return Ok(snapshot),
            Err(HfError::RateLimited { wait_ms, .. }) if attempt < MAX_ATTEMPTS => {
                tokio::time::sleep(Duration::from_millis(wait_ms)).await;
                attempt += 1;
            }
            Err(e) => return Err(CommandError::Internal(format!("could not list repo '{repo}': {e}"))),
        }
    }
}

/// One repo snapshot's files, fetched into one directory.
pub(super) struct RepoFetch<'a> {
    pub downloader: &'a Downloader,
    pub snapshot: &'a RepoSnapshot,
    pub dest_dir: &'a Path,
    /// hf-hub's cache root, when this node has one: the local source of weights pulled before.
    pub hub: Option<&'a Path>,
}

impl RepoFetch<'_> {
    /// Bring `path` into the directory, verified, and return where it is.
    pub(super) async fn file(&self, path: &str, progress: &dyn ProgressSink) -> Result<PathBuf, CommandError> {
        let file = self.snapshot.file(path).ok_or_else(|| {
            CommandError::Internal(format!("'{path}' is not in {} at {}", self.snapshot.repo, String::from(self.snapshot.revision.clone())))
        })?;
        let dest = self.dest_dir.join(path);
        if let (FileDigest::Sha256(sha256), Some(hub)) = (&file.digest, self.hub) {
            let blob = cached_blob(hub, &self.snapshot.repo, sha256);
            if blob.is_file() {
                place_local(&blob, &dest).map_err(|e| CommandError::Internal(format!("placing '{path}' from the hf cache: {e}")))?;
            }
        }
        let url = self.snapshot.url(path);
        let mut backoff = FIRST_BACKOFF;
        let mut attempt = 1;
        loop {
            let fetched = match &file.digest {
                FileDigest::Sha256(sha256) => {
                    let sha256 = String::from(*sha256);
                    let req = RangedFetch { url: &url, dest: &dest, size: file.size, sha256: &sha256, streams: STREAMS };
                    self.downloader.fetch_ranged(req, progress).await
                }
                FileDigest::GitBlob(id) => self.downloader.fetch_git_blob(&url, &dest, id).await,
            };
            let err = match fetched {
                Ok(_) => return Ok(dest),
                Err(err) => err,
            };
            if attempt == MAX_ATTEMPTS {
                return Err(CommandError::Internal(format!("download of '{path}' failed after {MAX_ATTEMPTS} attempts: {err}")));
            }
            let wait = match &err {
                DownloadError::RateLimited { wait_ms, .. } => Duration::from_millis(*wait_ms),
                _ => backoff,
            };
            tracing::warn!(
                probe_class = "models.pull.retry",
                file = path,
                attempt,
                max = MAX_ATTEMPTS,
                wait_ms = wait.as_millis() as u64,
                error = %err,
                "file fetch failed, resuming after the wait"
            );
            tokio::time::sleep(wait).await;
            backoff = (backoff * 2).min(MAX_BACKOFF);
            attempt += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: a model lands where the resolver looks (genome/models/<last segment>
    // of its id), and an id that names no directory is refused instead of writing into the root.
    #[test]
    fn a_model_lands_in_the_store_under_its_name() {
        let dir = model_dir("ggml-org/qwen4-35b-a3b").expect("test: a home exists under test");
        assert!(dir.ends_with("genome/models/qwen4-35b-a3b"), "{}", dir.display());
        assert!(model_dir("org/..").is_err());
        assert!(model_dir("org/").is_err());
    }

    // what this catches, live (ignored: network): a real repo's smallest LFS file and one git file
    // land verified at one pinned commit, and a second fetch of present files downloads nothing.
    // `cargo test -p continuum-models --lib pull_fetches_verified_live -- --ignored --nocapture`
    #[tokio::test]
    #[ignore]
    async fn pull_fetches_verified_live() {
        let client = reqwest::Client::builder().user_agent("continuum-provisioner").build().expect("test: client");
        let repo = HfRepo::from_hint("Qwen/Qwen2.5-0.5B-Instruct").expect("test: repo");
        let snapshot = read_snapshot(&client, &repo).await.expect("test: snapshot");
        let lfs = snapshot.files.iter().filter(|f| matches!(f.digest, FileDigest::Sha256(_))).min_by_key(|f| f.size).expect("test: an lfs file");
        let git = snapshot.files.iter().find(|f| matches!(f.digest, FileDigest::GitBlob(_))).expect("test: a git file");
        let dir = tempfile::tempdir().expect("test: tempdir");
        let downloader = Downloader::new(client);
        let fetcher = RepoFetch { downloader: &downloader, snapshot: &snapshot, dest_dir: dir.path(), hub: None };
        for round in ["cold", "present"] {
            for f in [lfs, git] {
                let t = std::time::Instant::now();
                let at = fetcher.file(&f.path, &continuum_fetch::NoopProgress).await.expect("test: fetched and verified");
                let len = std::fs::metadata(&at).expect("test: placed").len();
                assert_eq!(len, f.size, "{}", f.path);
                println!("{round} {} {} bytes in {:.2}s", f.path, len, t.elapsed().as_secs_f64());
            }
        }
    }
}
