//! The fetch executor: turn an `ArtifactSpec` into a placed file on disk.
//!
//! `Direct`/`HfFile`: the download is the artifact. `Zip`: the archive is downloaded, the member
//! with `dest`'s extension is extracted and placed, and the archive is dropped. Which downloader
//! verb runs is the spec's [`Content`]: a pinned file is fetched resumably and verified
//! (`Downloader::whole`), one the host publishes no digest for lands whole or not at all.

use std::path::{Path, PathBuf};

use super::{ArtifactSpec, Content, SourceKind};
use continuum_fetch::{DownloadError, Downloader, ProgressSink, Whole};
use continuum_host::durable::Staging;

#[derive(Debug, thiserror::Error)]
pub enum FetchError {
    #[error(transparent)]
    Download(#[from] DownloadError),
    #[error("zip error for {url}: {msg}")]
    Zip { url: String, msg: String },
    #[error("no .{want} member in archive {url}")]
    NoMember { url: String, want: String },
    /// A destination names the directory a file lands in, the file, and (for an archive) the
    /// extension of the member wanted; this one lacks a part.
    #[error("{} is not a destination a file can be placed at", path.display())]
    NoPlace { path: PathBuf },
    #[error("i/o at {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

/// Fetch `spec` and place the final artifact at `dest`. Returns the byte count at `dest`. A
/// failure is typed and leaves no half-placed file.
pub async fn fetch_and_place(
    spec: &ArtifactSpec,
    dest: &Path,
    downloader: &Downloader,
    progress: &dyn ProgressSink,
) -> Result<u64, FetchError> {
    match spec.source_kind {
        SourceKind::Direct | SourceKind::HfFile => download(spec, dest, downloader, progress).await,
        SourceKind::Zip => {
            let Some(want) = dest.extension().and_then(|ext| ext.to_str()).map(str::to_lowercase) else {
                return Err(FetchError::NoPlace { path: dest.to_path_buf() });
            };
            let archive = dest.with_extension("srczip");
            download(spec, &archive, downloader, progress).await?;
            let (from, to, url) = (archive.clone(), dest.to_path_buf(), spec.url.clone());
            let extracted = tokio::task::spawn_blocking(move || extract_member_by_ext(&from, &want, &to, &url)).await;
            // the archive is scratch whether or not its member was found, and the extraction's answer
            // stands. One that cannot be removed stays beside the artifact: the next fetch of this artifact
            // meets it at its name (an unpinned one is taken as it is, a pinned one only if its sha256 is the
            // one asked) and removes it then. What no fetch comes back for is the sweep's (card 30a423f7)
            let _ = tokio::fs::remove_file(&archive).await;
            extracted.map_err(|lost| FetchError::Zip { url: spec.url.clone(), msg: lost.to_string() })?
        }
    }
}

/// One file from `spec`'s URL to `dest`, by the verb its content calls for.
async fn download(spec: &ArtifactSpec, dest: &Path, downloader: &Downloader, progress: &dyn ProgressSink) -> Result<u64, FetchError> {
    match spec.content {
        Content::Unpinned => Ok(downloader.unpinned(&spec.url, dest, progress).await?),
        Content::Pinned(identity) => {
            let (dir, name) = place(dest)?;
            Ok(downloader.whole(Whole { url: &spec.url, dir: &dir, name: &name, identity }, progress).await?.bytes)
        }
    }
}

/// The held directory `dest` lands in (made if absent) and its name there.
fn place(dest: &Path) -> Result<(continuum_host::confine::Dir, PathBuf), FetchError> {
    let (Some(parent), Some(name)) = (dest.parent(), dest.file_name()) else {
        return Err(FetchError::NoPlace { path: dest.to_path_buf() });
    };
    let dir = continuum_host::confine::open_root(parent).map_err(|source| FetchError::Io { path: parent.to_path_buf(), source })?;
    Ok((dir, PathBuf::from(name)))
}

/// Extract the first archive member whose name ends in `.{want_ext}` into `dest` (blocking: call
/// under `spawn_blocking`). The member is written to a staging file and placed whole, so a crash
/// mid-extract never leaves a truncated file at `dest`.
fn extract_member_by_ext(archive: &Path, want_ext: &str, dest: &Path, url: &str) -> Result<u64, FetchError> {
    let zip_error = |error: zip::result::ZipError| FetchError::Zip { url: url.to_string(), msg: error.to_string() };
    let io_at = |path: &Path| {
        let path = path.to_path_buf();
        move |source: std::io::Error| FetchError::Io { path, source }
    };
    let file = std::fs::File::open(archive).map_err(io_at(archive))?;
    let mut zip = zip::ZipArchive::new(file).map_err(zip_error)?;
    let suffix = format!(".{want_ext}");
    for index in 0..zip.len() {
        let mut entry = zip.by_index(index).map_err(zip_error)?;
        if entry.is_file() && entry.name().to_lowercase().ends_with(&suffix) {
            let (dir, name) = place(dest)?;
            let mut staging = Staging::new(&dir).map_err(io_at(dest))?;
            let written = std::io::copy(&mut entry, staging.file()).map_err(io_at(dest))?;
            staging.replace(&name).map_err(io_at(dest))?;
            return Ok(written);
        }
    }
    Err(FetchError::NoMember { url: url.to_string(), want: want_ext.to_string() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use tempfile::TempDir;

    // what this catches: the zip-extract primitive pulls the .vrm out of an archive
    // (ignoring other members) and writes its exact bytes to dest — the core of
    // Rust-native avatar provisioning that replaces the python3 extractall.
    #[test]
    fn extract_member_by_ext_pulls_the_vrm() {
        let dir = TempDir::new().unwrap();
        let archive = dir.path().join("a.srczip");
        // Build a zip with a decoy + the real .vrm.
        {
            let f = std::fs::File::create(&archive).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opts = zip::write::FileOptions::default();
            zw.start_file("readme.txt", opts).unwrap();
            zw.write_all(b"ignore me").unwrap();
            zw.start_file("models/avatar.vrm", opts).unwrap();
            zw.write_all(b"VRM-BYTES-1234").unwrap();
            zw.finish().unwrap();
        }
        let dest = dir.path().join("out/female.vrm");
        let n = extract_member_by_ext(&archive, "vrm", &dest, "test://a").unwrap();
        assert_eq!(n, 14);
        assert_eq!(std::fs::read(&dest).unwrap(), b"VRM-BYTES-1234");
        let left: Vec<_> = std::fs::read_dir(dir.path().join("out")).unwrap().flatten().map(|entry| entry.file_name()).collect();
        assert_eq!(left, ["female.vrm"], "nothing is left beside the placed file");
    }

    // what this catches: an archive with no matching member fails LOUD (NoMember),
    // never silently placing nothing.
    #[test]
    fn extract_fails_loud_when_no_member_matches() {
        let dir = TempDir::new().unwrap();
        let archive = dir.path().join("a.srczip");
        {
            let f = std::fs::File::create(&archive).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opts = zip::write::FileOptions::default();
            zw.start_file("readme.txt", opts).unwrap();
            zw.write_all(b"no vrm here").unwrap();
            zw.finish().unwrap();
        }
        let dest = dir.path().join("female.vrm");
        let err = extract_member_by_ext(&archive, "vrm", &dest, "test://a").unwrap_err();
        assert!(matches!(err, FetchError::NoMember { .. }));
        assert!(!dest.exists());
    }
}
