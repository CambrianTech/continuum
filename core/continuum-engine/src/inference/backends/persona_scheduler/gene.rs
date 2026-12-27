//! One gene a turn runs under: its id, the adapter file it was loaded from, and its scale. Her blocks are
//! computed under a set of them, so the set is kept with her blocks when she stops: a mind resumed from
//! disk can load exactly the adapters her blocks were computed under, and learn, or be brought to a
//! lesson's context, before any turn of hers hands them back (the M5, 2026-11-26: a resumed resident's
//! every lesson was refused, "her genes were not served", until she next took a turn).

use std::path::PathBuf;

/// One gene: which, from where, how strongly.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Gene {
    pub id: String,
    pub path: PathBuf,
    pub scale: f32,
}

/// What a gene IS: the SHA-256 of its file's bytes. Two names over one file are one gene; one name over two
/// trainings are two (Codex on #6420: two Kimi trials both named `code`, b227a8b9 and a039ef95, resolved to
/// whichever loaded first, across minds).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct Artifact([u8; 32]);

impl Artifact {
    /// The artifact of the file at `path`, read through once.
    pub fn of_file(path: &std::path::Path) -> std::io::Result<Self> {
        use sha2::Digest;
        let mut hasher = sha2::Sha256::new();
        std::io::copy(&mut std::fs::File::open(path)?, &mut hasher)?;
        Ok(Self(hasher.finalize().into()))
    }

    #[cfg(test)]
    pub(crate) fn of_bytes(bytes: &[u8]) -> Self {
        use sha2::Digest;
        Self(sha2::Sha256::digest(bytes).into())
    }
}

impl std::fmt::Display for Artifact {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.iter().try_for_each(|byte| write!(f, "{byte:02x}"))
    }
}

/// A gene a turn wears: the gene as asked, what it is, and the engine's one adapter for it.
#[derive(Clone)]
pub struct WornGene {
    pub gene: Gene,
    pub artifact: Artifact,
    pub adapter: std::sync::Arc<llama::LoraAdapter>,
}

/// The identity of the genes a turn wears ([`signature`]).
pub(crate) fn genes_signature(worn: &[WornGene]) -> String {
    signature(worn.iter().map(|worn| (&worn.gene, &worn.artifact)))
}

/// The identity two gene sets compare by: each gene's artifact and scale, in one order. Neither its name nor the file
/// it was loaded from is what a gene is; its bytes are.
pub(super) fn signature<'a>(genes: impl Iterator<Item = (&'a Gene, &'a Artifact)>) -> String {
    let mut parts: Vec<String> = genes.map(|(gene, artifact)| format!("{artifact}:{}", gene.scale)).collect();
    parts.sort_unstable();
    parts.join(",")
}
