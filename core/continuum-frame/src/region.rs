//! A part of a surface, in normalized coordinates. A crop is a parameter of a fit pass, never a new surface.

/// Why four numbers are not a region.
#[derive(Clone, Copy, Debug, PartialEq, thiserror::Error)]
pub enum RegionError {
    #[error("a region edge is not a finite number")]
    NotFinite,
    #[error("a region edge is outside the surface (0 to 1)")]
    Outside,
    #[error("a region has no area")]
    Empty,
}

/// Four edges as fractions of the upright surface: 0,0 is its top left and 1,1 its bottom right. Named, so a
/// left and a top cannot be swapped unseen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Edges {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

/// Edges that enclose an area inside the surface.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Region(Edges);

use std::num::NonZeroU32;

/// A requested crop in upright pixels. The origin is inclusive.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PixelCrop {
    pub left: u32,
    pub top: u32,
    pub width: NonZeroU32,
    pub height: NonZeroU32,
}

impl Region {
    /// Both texture samplers and strided readers use these bounds.
    /// Round each edge to the nearest boundary and keep at least one pixel.
    pub fn pixels(self, (wide, tall): (NonZeroU32, NonZeroU32)) -> PixelCrop {
        let edges = self.edges();
        // an edge is 0 to 1 (`Region::new`), so each product is 0 to the extent
        let at = |edge: f32, extent: NonZeroU32| (f64::from(edge) * f64::from(extent.get())).round() as u32;
        let span = |low: f32, high: f32, extent: NonZeroU32| {
            let from = at(low, extent).min(extent.get() - 1);
            let until = at(high, extent).max(from + 1);
            (from, NonZeroU32::MIN.saturating_add(until - from - 1))
        };
        let (left, width) = span(edges.left, edges.right, wide);
        let (top, height) = span(edges.top, edges.bottom, tall);
        PixelCrop { left, top, width, height }
    }

    /// The whole surface.
    pub const WHOLE: Region = Region(Edges { left: 0.0, top: 0.0, right: 1.0, bottom: 1.0 });

    pub fn new(edges: Edges) -> Result<Region, RegionError> {
        let all = [edges.left, edges.top, edges.right, edges.bottom];
        if all.iter().any(|edge| !edge.is_finite()) {
            return Err(RegionError::NotFinite);
        }
        if all.iter().any(|edge| !(0.0..=1.0).contains(edge)) {
            return Err(RegionError::Outside);
        }
        if edges.left >= edges.right || edges.top >= edges.bottom {
            return Err(RegionError::Empty);
        }
        Ok(Region(edges))
    }

    pub fn edges(self) -> Edges {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upright_crop_rounds_once_and_never_reaches_past_the_last_pixel() {
        let w = NonZeroU32::new(463).unwrap();
        let h = NonZeroU32::new(370).unwrap();
        assert_eq!(Region::WHOLE.pixels((w,h)), PixelCrop { left: 0, top: 0, width: w, height: h });
        let corner = Region::new(Edges { left: 0.99999, top: 0.99999, right: 1.0, bottom: 1.0 }).unwrap();
        assert_eq!(corner.pixels((w,h)), PixelCrop { left:462, top:369, width:NonZeroU32::MIN, height:NonZeroU32::MIN });
        for x in 0..463 {
            let strip = Region::new(Edges { left:x as f32/463.0, right:(x+1) as f32/463.0, top:0.0, bottom:1.0 }).unwrap();
            assert_eq!(strip.pixels((w,h)), PixelCrop { left:x, top:0, width:NonZeroU32::MIN, height:h });
        }
    }

    // what this catches: a region a kernel would sample outside its texture or divide by: every such input is
    // refused here, once, so no backend validates it again.
    #[test]
    fn only_a_finite_area_inside_the_surface_is_a_region() {
        let region = |left, top, right, bottom| Region::new(Edges { left, top, right, bottom });
        let part = Edges { left: 0.25, top: 0.0, right: 0.75, bottom: 0.5 };
        assert_eq!(Region::new(part).map(Region::edges), Ok(part));
        assert_eq!(Region::new(Region::WHOLE.edges()), Ok(Region::WHOLE));
        assert_eq!(region(f32::NAN, 0.0, 1.0, 1.0), Err(RegionError::NotFinite));
        assert_eq!(region(0.0, 0.0, f32::INFINITY, 1.0), Err(RegionError::NotFinite));
        assert_eq!(region(-0.1, 0.0, 1.0, 1.0), Err(RegionError::Outside));
        assert_eq!(region(0.0, 0.0, 1.1, 1.0), Err(RegionError::Outside));
        assert_eq!(region(0.5, 0.0, 0.5, 1.0), Err(RegionError::Empty));
        assert_eq!(region(0.0, 0.8, 1.0, 0.2), Err(RegionError::Empty));
    }
}
