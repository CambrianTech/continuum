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

impl Region {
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
