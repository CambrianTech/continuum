//! Region sources for tests: the one place a test gets host memory for blocks.

use crate::{Region, RegionRefusal, Regions, TierKind};

/// Host memory in whole pages of the host's own size, on the tier named: what a device can address in place.
pub struct Pages(pub TierKind);

impl Regions for Pages {
    fn region(&self, bytes: usize) -> Result<Region, RegionRefusal> {
        let page = match continuum_host::page::size() {
            Ok(page) => page,
            Err(refused) => panic!("test: the host would not say what its page is: {refused}"),
        };
        Region::host(self.0, bytes.next_multiple_of(page), page)
    }

    fn create_named(&self, path: &std::path::Path, bytes: usize) -> Result<Region, RegionRefusal> {
        Ok(Region::opened(self.0, crate::MappedRegion::create_new(path, bytes)?))
    }

    fn opened(&self, mapping: crate::MappedRegion) -> Result<Region, RegionRefusal> {
        Ok(Region::opened(self.0, mapping))
    }

    fn held(&self, bytes: usize) -> Result<crate::Hold, RegionRefusal> {
        match bytes {
            0 => Err(RegionRefusal::Empty),
            bytes => Ok(crate::Hold::of(self.0, bytes, ())),
        }
    }
}
