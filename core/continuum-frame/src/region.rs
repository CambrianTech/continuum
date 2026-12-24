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

/// Edges as fractions of the upright surface: 0,0 is its top left and 1,1 its bottom right.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Region {
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
}

impl Region {
    /// The whole surface.
    pub const WHOLE: Region = Region { left: 0.0, top: 0.0, right: 1.0, bottom: 1.0 };

    pub fn new(left: f32, top: f32, right: f32, bottom: f32) -> Result<Region, RegionError> {
        let edges = [left, top, right, bottom];
        if edges.iter().any(|edge| !edge.is_finite()) {
            return Err(RegionError::NotFinite);
        }
        if edges.iter().any(|edge| !(0.0..=1.0).contains(edge)) {
            return Err(RegionError::Outside);
        }
        if left >= right || top >= bottom {
            return Err(RegionError::Empty);
        }
        Ok(Region { left, top, right, bottom })
    }

    /// Left, top, right, bottom.
    pub fn edges(self) -> [f32; 4] {
        [self.left, self.top, self.right, self.bottom]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: a region a kernel would sample outside its texture or divide by: every such input is
    // refused here, once, so no backend validates it again.
    #[test]
    fn only_a_finite_area_inside_the_surface_is_a_region() {
        assert_eq!(Region::new(0.25, 0.0, 0.75, 0.5).map(Region::edges), Ok([0.25, 0.0, 0.75, 0.5]));
        assert_eq!(Region::new(f32::NAN, 0.0, 1.0, 1.0), Err(RegionError::NotFinite));
        assert_eq!(Region::new(0.0, 0.0, f32::INFINITY, 1.0), Err(RegionError::NotFinite));
        assert_eq!(Region::new(-0.1, 0.0, 1.0, 1.0), Err(RegionError::Outside));
        assert_eq!(Region::new(0.0, 0.0, 1.1, 1.0), Err(RegionError::Outside));
        assert_eq!(Region::new(0.5, 0.0, 0.5, 1.0), Err(RegionError::Empty));
        assert_eq!(Region::new(0.0, 0.8, 1.0, 0.2), Err(RegionError::Empty));
    }
}
