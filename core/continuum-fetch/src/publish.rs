//! Publishing to Hugging Face: files committed to a repo as ONE commit on top of a pinned parent, the
//! mirror of [`crate::hf::RepoSnapshot`] (card 5a8d3276). Download and publish have one owner, so no node
//! needs the `hf` CLI to put an artifact out (the IntelMac and the M5 had none on 2026-12-12, when the
//! repaired `qwen3.5-4b-code-forged` GGUFs had to be republished).
//!
//! The protocol is the Hub's own, as its reference client speaks it (huggingface_hub `_commit_api.py`,
//! `lfs.py`):
//! 1. preupload: the Hub says, per file, whether it is kept in git (`regular`) or in LFS;
//! 2. LFS batch (git-lfs batch API, `basic` or `multipart`): an object the Hub already holds needs no
//!    transfer; otherwise one PUT, or one PUT per part then a completion naming each part's etag, then the
//!    verify the Hub asks for;
//! 3. commit: one NDJSON body, its header naming the parent commit, so a repo that moved since that
//!    commit refuses the commit instead of losing the other change.

use std::path::{Path, PathBuf};

use base64::Engine as _;
use continuum_proving_types::closed::GitSha;
use tokio::io::{AsyncReadExt, AsyncSeekExt};

use crate::hf::HfRepo;

const HUB: &str = "https://huggingface.co";
const LFS_JSON: &str = "application/vnd.git-lfs+json";
/// Bytes of a file's head the preupload reads to decide git or LFS (the reference client sends 512).
const SAMPLE: usize = 512;
/// Read size for streaming a file into a request body.
const READ_CHUNK: usize = 1 << 20;

/// One file to publish: where it goes in the repo, and the bytes on this node.
pub struct PublishFile<'a> {
    pub path_in_repo: &'a str,
    pub source: &'a Path,
}

/// One commit: `files` onto `repo` on top of `parent`, the commit the publisher read.
pub struct Publish<'a> {
    pub repo: &'a HfRepo,
    pub parent: &'a GitSha,
    pub summary: &'a str,
    pub description: &'a str,
    pub files: &'a [PublishFile<'a>],
}

#[derive(Debug, thiserror::Error)]
pub enum PublishError {
    #[error("{step}: {source}")]
    Http {
        step: &'static str,
        #[source]
        source: reqwest::Error,
    },
    #[error("{step} refused: HTTP {status}: {body}")]
    Refused { step: &'static str, status: u16, body: String },
    #[error("{step}: the Hub's answer is not the protocol's shape: {what}")]
    Malformed { step: &'static str, what: String },
    #[error("{}: {source}", path.display())]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

/// A file read once: its size, sha256 and head sample.
struct Prepared<'a> {
    file: &'a PublishFile<'a>,
    size: u64,
    sha256: String,
    sample: Vec<u8>,
}

#[derive(serde::Deserialize)]
struct Preupload {
    files: Vec<PreuploadFile>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct PreuploadFile {
    path: String,
    upload_mode: UploadMode,
}

#[derive(serde::Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
enum UploadMode {
    Regular,
    Lfs,
}

#[derive(serde::Deserialize)]
struct Batch {
    objects: Vec<BatchObject>,
}

#[derive(serde::Deserialize)]
struct BatchObject {
    oid: String,
    actions: Option<Actions>,
    error: Option<serde_json::Value>,
}

#[derive(serde::Deserialize)]
struct Actions {
    upload: Option<Action>,
    verify: Option<Action>,
}

#[derive(serde::Deserialize)]
struct Action {
    href: String,
    #[serde(default)]
    header: std::collections::BTreeMap<String, String>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Committed {
    commit_oid: String,
}

/// Publish `req` as one commit with `token`; returns the commit it landed as.
pub async fn publish(client: &reqwest::Client, token: &str, req: Publish<'_>) -> Result<GitSha, PublishError> {
    let mut prepared = Vec::with_capacity(req.files.len());
    for file in req.files {
        prepared.push(prepare(file).await?);
    }
    let modes = preupload(client, token, req.repo, &prepared).await?;
    let lfs: Vec<&Prepared<'_>> = prepared.iter().filter(|p| modes.get(p.file.path_in_repo) == Some(&UploadMode::Lfs)).collect();
    if !lfs.is_empty() {
        upload_lfs(client, token, req.repo, &lfs).await?;
    }
    let mut body = Vec::new();
    for line in commit_lines(&req, &prepared, &modes)? {
        body.extend_from_slice(line.to_string().as_bytes());
        body.push(b'\n');
    }
    let url = format!("{HUB}/api/models/{}/commit/main", req.repo);
    let resp = client.post(url).bearer_auth(token).header("content-type", "application/x-ndjson").body(body).send().await;
    let committed: Committed = answered("commit", resp).await?.json().await.map_err(|source| PublishError::Http { step: "commit", source })?;
    GitSha::try_from(committed.commit_oid.clone())
        .map_err(|_| PublishError::Malformed { step: "commit", what: format!("commitOid {:?}", committed.commit_oid) })
}

/// The NDJSON lines of the commit: its header (with the parent), then each file as LFS or as base64 git content.
fn commit_lines(
    req: &Publish<'_>,
    prepared: &[Prepared<'_>],
    modes: &std::collections::BTreeMap<String, UploadMode>,
) -> Result<Vec<serde_json::Value>, PublishError> {
    let parent: String = req.parent.clone().into();
    let mut lines = vec![serde_json::json!({
        "key": "header",
        "value": { "summary": req.summary, "description": req.description, "parentCommit": parent },
    })];
    for p in prepared {
        let path = p.file.path_in_repo;
        let line = match modes.get(path) {
            Some(UploadMode::Lfs) => serde_json::json!({
                "key": "lfsFile",
                "value": { "path": path, "algo": "sha256", "oid": p.sha256, "size": p.size },
            }),
            Some(UploadMode::Regular) => {
                let bytes = std::fs::read(p.file.source).map_err(io(p.file.source))?;
                serde_json::json!({
                    "key": "file",
                    "value": { "content": base64::engine::general_purpose::STANDARD.encode(bytes), "path": path, "encoding": "base64" },
                })
            }
            None => return Err(PublishError::Malformed { step: "preupload", what: format!("no upload mode for {path}") }),
        };
        lines.push(line);
    }
    Ok(lines)
}

async fn prepare<'a>(file: &'a PublishFile<'a>) -> Result<Prepared<'a>, PublishError> {
    let size = tokio::fs::metadata(file.source).await.map_err(io(file.source))?.len();
    let sha256 = crate::downloader::sha256_file(file.source).await.map_err(io(file.source))?;
    let mut sample = vec![0u8; SAMPLE.min(usize::try_from(size).unwrap_or(SAMPLE))]; // unwrap_or: a size past usize is past the sample, so the sample is whole
    tokio::fs::File::open(file.source).await.map_err(io(file.source))?.read_exact(&mut sample).await.map_err(io(file.source))?;
    Ok(Prepared { file, size, sha256, sample })
}

async fn preupload(
    client: &reqwest::Client,
    token: &str,
    repo: &HfRepo,
    prepared: &[Prepared<'_>],
) -> Result<std::collections::BTreeMap<String, UploadMode>, PublishError> {
    let files: Vec<_> = prepared
        .iter()
        .map(|p| serde_json::json!({ "path": p.file.path_in_repo, "sample": base64::engine::general_purpose::STANDARD.encode(&p.sample), "size": p.size }))
        .collect();
    let url = format!("{HUB}/api/models/{repo}/preupload/main");
    let resp = client.post(url).bearer_auth(token).json(&serde_json::json!({ "files": files })).send().await;
    let answer: Preupload = answered("preupload", resp).await?.json().await.map_err(|source| PublishError::Http { step: "preupload", source })?;
    Ok(answer.files.into_iter().map(|f| (f.path, f.upload_mode)).collect())
}

async fn upload_lfs(client: &reqwest::Client, token: &str, repo: &HfRepo, files: &[&Prepared<'_>]) -> Result<(), PublishError> {
    let objects: Vec<_> = files.iter().map(|p| serde_json::json!({ "oid": p.sha256, "size": p.size })).collect();
    let payload = serde_json::json!({
        "operation": "upload",
        "transfers": ["basic", "multipart"],
        "objects": objects,
        "hash_algo": "sha256",
        "ref": { "name": "main" },
    });
    let url = format!("{HUB}/{repo}.git/info/lfs/objects/batch");
    let resp = client.post(url).bearer_auth(token).header("accept", LFS_JSON).header("content-type", LFS_JSON).json(&payload).send().await;
    let batch: Batch = answered("lfs batch", resp).await?.json().await.map_err(|source| PublishError::Http { step: "lfs batch", source })?;
    for object in batch.objects {
        if let Some(error) = object.error {
            return Err(PublishError::Refused { step: "lfs batch", status: 0, body: format!("{}: {error}", object.oid) });
        }
        let file = files
            .iter()
            .find(|p| p.sha256 == object.oid)
            .ok_or_else(|| PublishError::Malformed { step: "lfs batch", what: format!("an object we did not ask for: {}", object.oid) })?;
        let Some(actions) = object.actions else { continue }; // the Hub already holds these bytes
        if let Some(upload) = actions.upload {
            transfer(client, file, &upload).await?;
        }
        if let Some(verify) = actions.verify {
            let resp = client
                .post(&verify.href)
                .bearer_auth(token)
                .header("accept", LFS_JSON)
                .json(&serde_json::json!({ "oid": file.sha256, "size": file.size }))
                .send()
                .await;
            answered("lfs verify", resp).await?;
        }
    }
    Ok(())
}

/// One object's bytes to the store: a single PUT, or (when the Hub names a `chunk_size`) one PUT per
/// numbered part then a completion listing each part's etag.
async fn transfer(client: &reqwest::Client, file: &Prepared<'_>, upload: &Action) -> Result<(), PublishError> {
    let Some(chunk) = upload.header.get("chunk_size") else {
        let resp = client.put(&upload.href).header("content-length", file.size).body(file_body(file.file.source, 0, file.size).await?).send().await;
        answered("lfs put", resp).await?;
        return Ok(());
    };
    let chunk: u64 = chunk.parse().map_err(|_| PublishError::Malformed { step: "lfs batch", what: format!("chunk_size {chunk:?}") })?;
    let parts = sorted_parts(&upload.header, file.size, chunk)?;
    let mut etags = Vec::with_capacity(parts.len());
    for (index, url) in parts.iter().enumerate() {
        let start = index as u64 * chunk;
        let len = chunk.min(file.size - start);
        let resp = client.put(url).header("content-length", len).body(file_body(file.file.source, start, len).await?).send().await;
        let done = answered("lfs part", resp).await?;
        let etag = done.headers().get("etag").and_then(|v| v.to_str().ok()).filter(|e| !e.is_empty());
        let etag = etag.ok_or_else(|| PublishError::Malformed { step: "lfs part", what: format!("part {} has no etag", index + 1) })?;
        etags.push(serde_json::json!({ "partNumber": index + 1, "etag": etag }));
    }
    let resp = client
        .post(&upload.href)
        .header("accept", LFS_JSON)
        .header("content-type", LFS_JSON)
        .json(&serde_json::json!({ "oid": file.sha256, "parts": etags }))
        .send()
        .await;
    answered("lfs complete", resp).await?;
    Ok(())
}

/// The part URLs in part order: the header's numeric keys, exactly one per `chunk` of the file.
fn sorted_parts(header: &std::collections::BTreeMap<String, String>, size: u64, chunk: u64) -> Result<Vec<String>, PublishError> {
    let mut parts: Vec<(u64, &String)> = header
        .iter()
        .filter_map(|(key, url)| key.parse::<u64>().ok().filter(|_| key.bytes().all(|b| b.is_ascii_digit())).map(|n| (n, url)))
        .collect();
    parts.sort_by_key(|(n, _)| *n);
    if chunk == 0 || parts.len() as u64 != size.div_ceil(chunk) {
        return Err(PublishError::Malformed { step: "lfs batch", what: format!("{} part urls for {size} bytes at chunk {chunk}", parts.len()) });
    }
    Ok(parts.into_iter().map(|(_, url)| url.clone()).collect())
}

/// `len` bytes of `path` from `start`, streamed.
async fn file_body(path: &Path, start: u64, len: u64) -> Result<reqwest::Body, PublishError> {
    let mut f = tokio::fs::File::open(path).await.map_err(io(path))?;
    f.seek(std::io::SeekFrom::Start(start)).await.map_err(io(path))?;
    let stream = futures_util::stream::unfold((f.take(len), vec![0u8; READ_CHUNK]), |(mut r, mut buf)| async move {
        match r.read(&mut buf).await {
            Ok(0) => None,
            Ok(n) => Some((Ok::<Vec<u8>, std::io::Error>(buf[..n].to_vec()), (r, buf))),
            Err(e) => Some((Err(e), (r, buf))),
        }
    });
    Ok(reqwest::Body::wrap_stream(stream))
}

/// The response when it succeeded; its status and body when the Hub refused.
async fn answered(step: &'static str, resp: Result<reqwest::Response, reqwest::Error>) -> Result<reqwest::Response, PublishError> {
    let resp = resp.map_err(|source| PublishError::Http { step, source })?;
    let status = resp.status();
    if status.is_success() {
        return Ok(resp);
    }
    let body = resp.text().await.map_err(|source| PublishError::Http { step, source })?;
    Err(PublishError::Refused { step, status: status.as_u16(), body })
}

fn io(path: &Path) -> impl FnOnce(std::io::Error) -> PublishError + '_ {
    move |source| PublishError::Io { path: path.to_path_buf(), source }
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: part URLs go out in part order (numeric, not lexical: "10" after "9"), the
    // non-numeric `chunk_size` key is not a part, and a header with the wrong part count is refused
    // before any byte is sent.
    #[test]
    fn parts_go_in_numeric_order_and_their_count_must_match() {
        let mut header = std::collections::BTreeMap::new();
        header.insert("chunk_size".to_string(), "4".to_string());
        for n in 1..=10 {
            header.insert(n.to_string(), format!("u{n}"));
        }
        let parts = sorted_parts(&header, 38, 4).expect("ten parts for 38 bytes at 4");
        assert_eq!(parts.first().map(String::as_str), Some("u1"));
        assert_eq!(parts.last().map(String::as_str), Some("u10"));
        assert_eq!(parts[8], "u9");
        assert!(sorted_parts(&header, 41, 4).is_err(), "11 parts needed, 10 given");
    }

    // what this catches: the commit names its parent, an LFS file goes by its sha256 and size, a git
    // file by its base64 content, and a file the preupload gave no mode is refused, never dropped.
    #[test]
    fn the_commit_names_its_parent_and_each_file_by_its_mode() {
        let dir = tempfile::tempdir().expect("test: tempdir");
        let small = dir.path().join("card.json");
        std::fs::write(&small, b"{}").expect("test: write");
        let files = [PublishFile { path_in_repo: "card.json", source: &small }, PublishFile { path_in_repo: "w.gguf", source: &small }];
        let parent = GitSha::try_from("6cfe43981913730b1abc4ad520510a24b3f05922".to_string()).expect("test: sha");
        let repo = HfRepo::from_hint("continuum-ai/x").expect("test: repo");
        let req = Publish { repo: &repo, parent: &parent, summary: "s", description: "d", files: &files };
        let prepared: Vec<_> = files.iter().map(|file| Prepared { file, size: 2, sha256: "ab".repeat(32), sample: b"{}".to_vec() }).collect();
        let mut modes = std::collections::BTreeMap::new();
        modes.insert("card.json".to_string(), UploadMode::Regular);
        modes.insert("w.gguf".to_string(), UploadMode::Lfs);
        let lines = commit_lines(&req, &prepared, &modes).expect("lines");
        assert_eq!(lines[0]["value"]["parentCommit"], "6cfe43981913730b1abc4ad520510a24b3f05922");
        assert_eq!(lines[1]["key"], "file");
        assert_eq!(lines[1]["value"]["content"], "e30=");
        assert_eq!(lines[2]["key"], "lfsFile");
        assert_eq!(lines[2]["value"]["oid"], "ab".repeat(32));
        modes.remove("w.gguf");
        assert!(commit_lines(&req, &prepared, &modes).is_err());
    }
}
