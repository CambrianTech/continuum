//! Each file a region maps, claimed for its holder (ONE-FRAME-ONE-MEMORY step 1a-ii): the region registers its file's
//! identity under the holder's name when it maps it and releases it when it drops (`continuum_blocks::Claims`), and the
//! walk of this process's mapped files (`resources/mapped`) is attributed by identity. A holder is charged what the OS
//! measures resident of its files, never their length: a mind's KV file is sparse and sized to her whole window, so its
//! length would charge every untouched page. A mapped file no claim names stays unowned, and is named by identity.
//!
//! Reporting only, for now: the place's account carries what each holder holds of its files, and admission still reads
//! the mapped pages inside what others hold. Their move into the placer core as each holder's holding is step 1a-ii-b.

use std::collections::{BTreeMap, HashMap};

use continuum_host::file_identity::FileIdentity;
use continuum_host::process_usage::MappedFile;

/// The claimed files: each file's holder, and how many regions map it under that claim.
#[derive(Debug, Default)]
pub(super) struct Mappings {
    claimed: HashMap<FileIdentity, Claimed>,
}

#[derive(Debug)]
struct Claimed {
    holder: String,
    regions: usize,
}

impl Mappings {
    /// `holder` maps `file` in one more region. A file one holder claims and another maps is charged to the newer: the
    /// older's claim is the defect, named by a probe.
    pub(super) fn claim(&mut self, file: FileIdentity, holder: &str) {
        match self.claimed.get_mut(&file) {
            Some(claimed) if claimed.holder == holder => claimed.regions += 1,
            Some(claimed) => {
                continuum_base::probe!(class = "resources.mapping.reclaimed", volume = file.volume, index = file.index, from = %claimed.holder, to = holder, "a file another holder claims was mapped by this one: it is charged to the newer");
                *claimed = Claimed { holder: holder.to_owned(), regions: 1 };
            }
            None => {
                self.claimed.insert(file, Claimed { holder: holder.to_owned(), regions: 1 });
            }
        }
    }

    /// One region mapping `file` dropped: the claim goes with its last region.
    pub(super) fn release(&mut self, file: FileIdentity) {
        if let Some(claimed) = self.claimed.get_mut(&file) {
            claimed.regions = claimed.regions.saturating_sub(1);
            if claimed.regions == 0 {
                self.claimed.remove(&file);
            }
        }
    }

    /// Per holder, what `files` (one walk) measured resident of the files it claims.
    pub(super) fn resident<'a>(&'a self, files: &[MappedFile]) -> BTreeMap<&'a str, u64> {
        let mut held: BTreeMap<&str, u64> = BTreeMap::new();
        for file in files {
            if let Some(claimed) = self.claimed.get(&file.file) {
                let bytes = held.entry(claimed.holder.as_str()).or_default();
                *bytes = bytes.saturating_add(file.resident);
            }
        }
        held
    }

    /// The files of `files` (one walk) that no claim names, with what is resident of each.
    pub(super) fn unclaimed(&self, files: &[MappedFile]) -> Vec<MappedFile> {
        files.iter().filter(|file| !self.claimed.contains_key(&file.file)).copied().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(index: u64, resident: u64) -> MappedFile {
        MappedFile { file: FileIdentity { volume: 1, index }, resident }
    }

    // what this catches: a holder charged its file's length or another's pages, a claim that outlives the region
    // mapping it, or a file mapped twice released at the first drop. A holder is charged the walk's resident bytes of
    // the files it claims; the claim lasts until its last region drops; an unclaimed file is named with its bytes.
    #[test]
    fn a_holder_is_charged_what_is_resident_of_its_files_while_a_region_maps_them() {
        let mut mappings = Mappings::default();
        let walk = [file(1, 300), file(2, 50), file(3, 7)];
        mappings.claim(walk[0].file, "mind/a");
        mappings.claim(walk[0].file, "mind/a");
        mappings.claim(walk[1].file, "mind/b");
        assert_eq!(mappings.resident(&walk), BTreeMap::from([("mind/a", 300), ("mind/b", 50)]));
        assert_eq!(mappings.unclaimed(&walk), vec![walk[2]], "the file no claim names, with its bytes");
        mappings.release(walk[0].file);
        assert_eq!(mappings.resident(&walk).get("mind/a"), Some(&300), "a second region still maps it");
        mappings.release(walk[0].file);
        assert_eq!(mappings.resident(&walk).get("mind/a"), None, "gone with its last region");
        assert_eq!(mappings.unclaimed(&walk).len(), 2);
    }
}
