//! Hugging Face as a byte source: a repo read at one pinned commit, every file with the digest
//! its download is verified against. The upstream provenance for the bases imported from it
//! (GENOME-FOUNDRY-SENTINEL.md Part 10, point 6): its commit and per-file sha256 are the record
//! a base digest is checked against.
//!
//! One owner for what every HF caller repeated: the repo parsed from a hint ([`HfRepo`]), the
//! API token ([`token`]), the pinned listing ([`RepoSnapshot`]), and a pinned file's URL.

use continuum_proving_types::closed::{GitSha, Sha256};

use crate::rate_limit::RateLimit;

/// An `owner/name` model repo on huggingface.co.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct HfRepo(String);

impl HfRepo {
    /// The repo a hint names: `owner/name`, `huggingface.co/owner/name` or its URL, with an
    /// optional `:tag` (a quant hint such as `:Q4_K_M`) that is not part of the repo. A hint
    /// on another host (`docker.io/ai/qwen2.5`) or of another shape is `None`: never guessed.
    pub fn from_hint(hint: &str) -> Option<Self> {
        let hint = hint.trim();
        let hint = hint.strip_prefix("https://").or_else(|| hint.strip_prefix("http://")).unwrap_or(hint);
        let body = match hint.strip_prefix("huggingface.co/") {
            Some(body) => body,
            None if hint.split('/').next().is_some_and(|host| host.contains('.')) => return None,
            None => hint,
        };
        let body = body.split(':').next().unwrap_or(body).trim_matches('/');
        let mut parts = body.split('/');
        match (parts.next(), parts.next(), parts.next()) {
            (Some(owner), Some(name), None) if !owner.is_empty() && !name.is_empty() => Some(Self(body.to_string())),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for HfRepo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// HF's API token: `HF_TOKEN`, else the token the `hf` CLI stored at login (`$HF_HOME/token`,
/// `~/.cache/huggingface/token`). `None` reads public repos anonymously; a gated repo then
/// answers 401, loudly.
pub fn token() -> Option<String> {
    std::env::var("HF_TOKEN").ok().filter(|t| !t.trim().is_empty()).or_else(|| {
        let home = std::env::var("HF_HOME")
            .map(std::path::PathBuf::from)
            .ok()
            .or_else(|| dirs::home_dir().map(|h| h.join(".cache").join("huggingface")))?;
        std::fs::read_to_string(home.join("token")).ok().map(|t| t.trim().to_string()).filter(|t| !t.is_empty())
    })
}

/// Where hf-hub's cache under `hub` keeps an LFS file of `repo`: `models--<owner>--<name>/blobs/`
/// named by the content sha256. A model pulled through hf-hub before is found here by its digest
/// and placed without downloading it again ([`crate::placed::place_local`]).
pub fn cached_blob(hub: &std::path::Path, repo: &HfRepo, sha256: &Sha256) -> std::path::PathBuf {
    hub.join(format!("models--{}", repo.0.replace('/', "--"))).join("blobs").join(String::from(*sha256))
}

/// What a file's bytes must hash to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileDigest {
    /// An LFS file: the sha256 of its content (`lfs.oid`). Every weight file is one.
    Sha256(Sha256),
    /// A file kept in git itself (config, tokenizer): its git object id, the sha1 of
    /// `blob <len>\0` followed by its bytes.
    GitBlob(GitSha),
}

/// One file of a repo at its pinned commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoFile {
    pub path: String,
    pub size: u64,
    pub digest: FileDigest,
}

/// A repo as one commit publishes it: the listing and every download name that commit, so a
/// file cannot change between being chosen and being fetched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoSnapshot {
    pub repo: HfRepo,
    pub revision: GitSha,
    pub files: Vec<RepoFile>,
}

#[derive(Debug, thiserror::Error)]
pub enum HfError {
    #[error("hf api error for {repo}: {source}")]
    Http {
        repo: HfRepo,
        #[source]
        source: reqwest::Error,
    },
    /// The host asked us to wait (its own Retry-After / rate-limit headers): the caller waits
    /// `wait_ms` before asking `repo` again, never into a 429-then-ban.
    #[error("huggingface rate-limited {repo}: wait {wait_ms} ms (the host's own Retry-After)")]
    RateLimited { repo: HfRepo, wait_ms: u64 },
    /// The repo's head is not a commit sha, so nothing can be pinned to it.
    #[error("{repo} reported a head that is not a commit sha")]
    NoRevision { repo: HfRepo },
    /// A file listed with no digest that parses: there is nothing to verify its download against.
    #[error("{repo} lists {path} without a digest to verify it against")]
    Unverifiable { repo: HfRepo, path: String },
}

#[derive(serde::Deserialize)]
struct TreeEntry {
    #[serde(rename = "type")]
    entry_type: String,
    path: String,
    #[serde(default)]
    size: u64,
    /// The git object id (sha1): the digest of a file kept in git.
    oid: String,
    /// Present on LFS files; its `oid` is the sha256 of the content.
    lfs: Option<Lfs>,
}

#[derive(serde::Deserialize)]
struct Lfs {
    oid: String,
}

#[derive(serde::Deserialize)]
struct Revision {
    sha: String,
}

impl RepoSnapshot {
    /// The repo at its current head, pinned: the head's commit is read once, and the tree, every
    /// size and digest, and every later download name that commit.
    pub async fn read(client: &reqwest::Client, repo: &HfRepo) -> Result<Self, HfError> {
        let head: Revision = api_json(client, repo, &format!("https://huggingface.co/api/models/{repo}/revision/main")).await?;
        let revision = GitSha::try_from(head.sha).map_err(|_| HfError::NoRevision { repo: repo.clone() })?;
        let pinned = String::from(revision.clone());
        let entries: Vec<TreeEntry> =
            api_json(client, repo, &format!("https://huggingface.co/api/models/{repo}/tree/{pinned}?recursive=true")).await?;
        Ok(Self { repo: repo.clone(), revision, files: files_of_tree(repo, entries)? })
    }

    /// The download URL of `path` at this snapshot's commit.
    pub fn url(&self, path: &str) -> String {
        format!("https://huggingface.co/{}/resolve/{}/{path}", self.repo, String::from(self.revision.clone()))
    }

    pub fn file(&self, path: &str) -> Option<&RepoFile> {
        self.files.iter().find(|f| f.path == path)
    }
}

/// The files of a tree listing, each with its digest. A file whose digest does not parse refuses
/// the whole listing: a repo that cannot be verified is never offered.
fn files_of_tree(repo: &HfRepo, entries: Vec<TreeEntry>) -> Result<Vec<RepoFile>, HfError> {
    entries
        .into_iter()
        .filter(|e| e.entry_type == "file")
        .map(|e| {
            let digest = match e.lfs {
                Some(lfs) => Sha256::try_from(lfs.oid).ok().map(FileDigest::Sha256),
                None => GitSha::try_from(e.oid).ok().map(FileDigest::GitBlob),
            };
            match digest {
                Some(digest) => Ok(RepoFile { path: e.path, size: e.size, digest }),
                None => Err(HfError::Unverifiable { repo: repo.clone(), path: e.path }),
            }
        })
        .collect()
}

/// One GET against the HF API, read as JSON. The host's rate-limit signal is read BEFORE
/// `error_for_status` turns a 429 into an opaque error.
async fn api_json<T: serde::de::DeserializeOwned>(client: &reqwest::Client, repo: &HfRepo, url: &str) -> Result<T, HfError> {
    let http = |source| HfError::Http { repo: repo.clone(), source };
    let mut req = client.get(url).header("user-agent", "continuum-provisioner");
    if let Some(token) = token() {
        req = req.bearer_auth(token);
    }
    let resp = req.send().await.map_err(http)?;
    let now_ms = continuum_base::time::EpochMs::now().millis();
    let wait = RateLimit::from_response(resp.status().as_u16(), resp.headers(), now_ms).remaining_wait_ms(now_ms);
    if wait > 0 {
        return Err(HfError::RateLimited { repo: repo.clone(), wait_ms: wait });
    }
    resp.error_for_status().map_err(http)?.json().await.map_err(http)
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: every hint form callers pass names the same repo, a quant tag never
    // leaks into it, and another host is refused instead of guessed (models/pull's hf_repo_id
    // and the catalog's normalize_repo disagreed on both before they became this one owner).
    #[test]
    fn a_hint_names_its_repo_or_nothing() {
        let want = Some("bartowski/Foo-GGUF");
        for hint in [
            "bartowski/Foo-GGUF",
            "huggingface.co/bartowski/Foo-GGUF",
            "https://huggingface.co/bartowski/Foo-GGUF/",
            "huggingface.co/bartowski/Foo-GGUF:Q4_K_M",
        ] {
            assert_eq!(HfRepo::from_hint(hint).as_ref().map(HfRepo::as_str), want, "{hint}");
        }
        for hint in ["docker.io/ai/qwen2.5:7B-Q4_K_M", "bartowski", "huggingface.co/a/b/c", ""] {
            assert_eq!(HfRepo::from_hint(hint), None, "{hint}");
        }
    }

    // what this catches: each file carries the digest its download can be checked against: an
    // LFS file its content sha256 (never the git blob's sha1), a git file its object id; a file
    // with neither refuses the listing.
    #[test]
    fn a_listed_file_carries_the_digest_its_bytes_are_checked_against() {
        let repo = HfRepo::from_hint("ggml-org/Qwen4-35B-A3B-GGUF").expect("test: repo");
        let content = "3541f3a49fa532033534566924d059f408365636fb0bb7e43743e3a1868e972c";
        let tree = format!(
            r#"[
              {{"type":"directory","oid":"0000000000000000000000000000000000000000","size":0,"path":"sub"}},
              {{"type":"file","oid":"a1b2c3d4e5f60718293a4b5c6d7e8f9012345678","size":1520,"path":"config.json"}},
              {{"type":"file","oid":"152c1ce1743b904285b88f6a7d99cf1a66135330","size":10948032,
                "lfs":{{"oid":"{content}","size":10948032,"pointerSize":136}},
                "path":"Qwen4-35B-A3B-Q4_K_M-00001-of-00003.gguf"}}
            ]"#
        );
        let entries: Vec<TreeEntry> = serde_json::from_str(&tree).expect("test: HF's tree shape parses");
        let files = files_of_tree(&repo, entries).expect("test: verifiable");
        assert_eq!(files.len(), 2, "a directory is not a file");
        assert!(matches!(&files[0].digest, FileDigest::GitBlob(id) if String::from(id.clone()) == "a1b2c3d4e5f60718293a4b5c6d7e8f9012345678"));
        assert!(matches!(&files[1].digest, FileDigest::Sha256(sha) if String::from(*sha) == content));

        let bad = r#"[{"type":"file","oid":"not-a-sha","size":9,"path":"m.gguf"}]"#;
        let entries: Vec<TreeEntry> = serde_json::from_str(bad).expect("test: HF's tree shape parses");
        assert!(matches!(files_of_tree(&repo, entries), Err(HfError::Unverifiable { path, .. }) if path == "m.gguf"));
    }

    // what this catches: the cache path is hf-hub's own layout, so a blob hf-hub wrote is found.
    #[test]
    fn a_cached_blob_is_where_hf_hub_keeps_it() {
        let repo = HfRepo::from_hint("ggml-org/Qwen4-35B-A3B-GGUF").expect("test: repo");
        let sha = Sha256::from_bytes([0xab; 32]);
        assert_eq!(
            cached_blob(std::path::Path::new("/hub"), &repo, &sha),
            std::path::Path::new("/hub/models--ggml-org--Qwen4-35B-A3B-GGUF/blobs").join("ab".repeat(32))
        );
    }

    // what this catches: a download URL names the snapshot's commit, never `main`.
    #[test]
    fn a_snapshot_url_names_its_commit() {
        let snapshot = RepoSnapshot {
            repo: HfRepo::from_hint("bartowski/Foo-GGUF").expect("test: repo"),
            revision: GitSha::try_from("0123456789abcdef0123456789abcdef01234567".to_string()).expect("test: sha"),
            files: Vec::new(),
        };
        assert_eq!(
            snapshot.url("Foo-Q4_K_M.gguf"),
            "https://huggingface.co/bartowski/Foo-GGUF/resolve/0123456789abcdef0123456789abcdef01234567/Foo-Q4_K_M.gguf"
        );
    }
}
