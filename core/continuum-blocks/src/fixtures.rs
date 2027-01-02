//! Region sources for tests: the one place a test gets host memory for blocks.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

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

    fn backed(&self, _dir: &std::path::Path, bytes: usize) -> Result<crate::Hold, RegionRefusal> {
        match bytes {
            0 => Err(RegionRefusal::Empty),
            bytes => Ok(crate::Hold::of(TierKind::Flash, bytes, ())),
        }
    }
}

/// A drive with a fixed room for backings, and [`Pages`] of memory: a backing past what is left is refused, and a
/// dropped one gives its bytes back, so a test reads `left` to see what is held.
pub struct Drive {
    left: Arc<AtomicUsize>,
}

impl Drive {
    pub fn with_room(bytes: usize) -> Self {
        Self { left: Arc::new(AtomicUsize::new(bytes)) }
    }

    /// The room no backing holds now.
    pub fn left(&self) -> usize {
        self.left.load(Ordering::Relaxed)
    }
}

/// One backing's bytes, back on its drive when dropped.
struct Backed(Arc<AtomicUsize>, usize);

impl Drop for Backed {
    fn drop(&mut self) {
        self.0.fetch_add(self.1, Ordering::Relaxed);
    }
}

impl Regions for Drive {
    fn region(&self, bytes: usize) -> Result<Region, RegionRefusal> {
        Pages(TierKind::Ram).region(bytes)
    }

    fn create_named(&self, path: &std::path::Path, bytes: usize) -> Result<Region, RegionRefusal> {
        Pages(TierKind::Ram).create_named(path, bytes)
    }

    fn opened(&self, mapping: crate::MappedRegion) -> Result<Region, RegionRefusal> {
        Pages(TierKind::Ram).opened(mapping)
    }

    fn held(&self, bytes: usize) -> Result<crate::Hold, RegionRefusal> {
        Pages(TierKind::Ram).held(bytes)
    }

    fn backed(&self, _dir: &std::path::Path, bytes: usize) -> Result<crate::Hold, RegionRefusal> {
        if bytes == 0 {
            return Err(RegionRefusal::Empty);
        }
        let taken = self.left.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |left| left.checked_sub(bytes));
        match taken {
            Ok(_) => Ok(crate::Hold::of(TierKind::Flash, bytes, Backed(Arc::clone(&self.left), bytes))),
            Err(_) => Err(RegionRefusal::NoRoom { bytes, tier: TierKind::Flash }),
        }
    }
}
