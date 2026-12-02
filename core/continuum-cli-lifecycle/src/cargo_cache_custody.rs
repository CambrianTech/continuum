//! Producer declaration for build inputs which have no runtime consumers.
//!
//! This is not inferred from package names, file extensions or an empty pin set.
//! The producer must invalidate before changing its output contract, publish only
//! after successful generation, and emit the generation in Cargo's output.
//! Removing that captured output before reclamation makes Cargo rerun the
//! producer before linking again. Watching a self-written receipt is forbidden:
//! it makes otherwise unchanged builds perpetually stale.
//! Unknown producers and outputs are never covered by this declaration.
use std::{fs, io, path::Path};
use sha2::{Digest, Sha256};

pub const RECEIPT: &str = "cargo-static-inputs.receipt";
const CONTRACT: &str = "cargo-static-link-inputs-v1\nbuild\nlib\n";
pub const METADATA: &str = "cargo:metadata=continuum_static_inputs=";

/// Only these producer-owned children are certified; siblings remain unknown.
pub const CHILDREN: [&str; 2] = ["build", "lib"];

pub fn invalidate(out: &Path) -> io::Result<()> {
    match fs::remove_file(out.join(RECEIPT)) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// The caller proves static linkage and embeds/copies every runtime asset out of
/// these children. This declaration cannot certify arbitrary Cargo build output.
pub fn publish_static_inputs(out: &Path) -> io::Result<String> {
    use std::io::Write;
    let generation = generation(out)?;
    let mut file = fs::OpenOptions::new().write(true).create_new(true).open(out.join(RECEIPT))?;
    file.write_all(CONTRACT.as_bytes())?;
    writeln!(file, "{generation}")?;
    file.sync_all()?;
    Ok(generation)
}

pub fn declared_static_inputs(out: &Path) -> bool {
    // A partial/foreign receipt is unknown, never partial permission. Bound the
    // read by this exact schema instead of allocating an arbitrary file body.
    use std::io::Read;
    let Ok(file) = fs::File::open(out.join(RECEIPT)) else { return false; };
    let expected_len = CONTRACT.len() + 64 + 1;
    let mut bytes = Vec::with_capacity(expected_len + 1);
    if file.take((expected_len + 1) as u64).read_to_end(&mut bytes).is_err()
        || bytes.len() != expected_len || !bytes.starts_with(CONTRACT.as_bytes()) {
        return false;
    }
    let Ok(saved) = std::str::from_utf8(&bytes[CONTRACT.len()..]) else { return false; };
    let saved = saved.trim_end_matches('\n');
    if saved.len() != 64 || !saved.bytes().all(|byte| byte.is_ascii_hexdigit()) { return false; }
    // Cargo replaces this provenance on successful legacy/different producer
    // runs. A failed legacy run may leave it, so exact content custody is also
    // required below; a stale stamp never certifies changed/new runtime assets.
    let Some(parent) = out.parent() else { return false; };
    let Ok(output) = fs::File::open(parent.join("output")) else { return false; };
    use std::io::BufRead;
    let declaration = format!("{METADATA}{saved}");
    if !io::BufReader::new(output).lines().any(|line| line.is_ok_and(|line| line == declaration)) {
        return false;
    }
    generation(out).is_ok_and(|current| current == saved)
}

/// The children's generation: a hash over the producer's outputs as `producer_outputs` walks them (each entry's
/// name, kind, length and content digest), the one reading of those files this build makes.
fn generation(out: &Path) -> io::Result<String> {
    let mut hash = Sha256::new();
    for entry in super::producer_outputs::walk(out, &CHILDREN)? {
        hash.update((entry.relative.len() as u64).to_le_bytes());
        hash.update(entry.relative.as_bytes());
        match entry.kind {
            super::producer_outputs::Kind::Dir => hash.update([1u8]),
            super::producer_outputs::Kind::File { len, digest } => {
                hash.update([0u8]);
                hash.update(len.to_le_bytes());
                hash.update(digest);
            }
        }
    }
    Ok(format!("{:x}", hash.finalize()))
}
