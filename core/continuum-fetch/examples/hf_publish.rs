//! Publish files to a Hugging Face repo as one commit on a pinned parent (`continuum_fetch::publish`).
//! The token is the one HF token reader's (`hf::token`: HF_TOKEN, else the stored token file).
//!
//! Usage: `hf_publish <owner/repo> <parent-commit> <summary> <path-in-repo>=<file> [...]`
//! The description is read from stdin.

use std::io::Read as _;

use continuum_fetch::hf::{token, HfRepo};
use continuum_fetch::publish::{publish, Publish, PublishFile};
use continuum_proving_types::closed::GitSha;

#[tokio::main]
async fn main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [repo, parent, summary, files @ ..] = args.as_slice() else {
        return Err("usage: hf_publish <owner/repo> <parent-commit> <summary> <path-in-repo>=<file> [...]".into());
    };
    let repo = HfRepo::from_hint(repo).ok_or_else(|| format!("{repo}: not an owner/repo"))?;
    let parent = GitSha::try_from(parent.clone()).map_err(|_| format!("{parent}: not a full commit sha"))?;
    let pairs: Vec<(&str, std::path::PathBuf)> = files
        .iter()
        .map(|f| f.split_once('=').map(|(p, s)| (p, std::path::PathBuf::from(s))).ok_or_else(|| format!("{f}: want path-in-repo=file")))
        .collect::<Result<_, _>>()?;
    let files: Vec<PublishFile<'_>> = pairs.iter().map(|(p, s)| PublishFile { path_in_repo: p, source: s }).collect();
    let mut description = String::new();
    std::io::stdin().read_to_string(&mut description).map_err(|e| format!("stdin: {e}"))?;
    let token = token().ok_or("no Hugging Face token (HF_TOKEN or the stored token file)")?;
    let client = reqwest::Client::builder().user_agent("continuum-publisher").build().map_err(|e| e.to_string())?;
    let started = std::time::Instant::now();
    let commit = publish(&client, &token, Publish { repo: &repo, parent: &parent, summary, description: &description, files: &files })
        .await
        .map_err(|e| e.to_string())?;
    println!("{repo}: committed {} in {:.1}s", String::from(commit), started.elapsed().as_secs_f64());
    Ok(())
}
