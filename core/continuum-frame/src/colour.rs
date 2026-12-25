//! The colour facts of a YUV surface, and the one matrix that turns its samples into RGB.

/// Which standard's luma weights the surface was encoded with.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Matrix {
    Bt601,
    Bt709,
    /// BT.2020 non-constant luminance only; the constant-luminance form is not a matrix and is not representable.
    Bt2020,
}

impl Matrix {
    /// The standard's red and blue luma weights (Kr, Kb). Green's is what remains of one.
    fn weights(self) -> (f64, f64) {
        match self {
            Matrix::Bt601 => (0.299, 0.114),
            Matrix::Bt709 => (0.2126, 0.0722),
            Matrix::Bt2020 => (0.2627, 0.0593),
        }
    }
}

/// Whether 8-bit samples use the whole range or the broadcast one (luma 16 to 235, chroma 16 to 240).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Range {
    Limited,
    Full,
}

/// Where a half-size chroma sample sits against the luma samples it covers.
///
/// In luma coordinates where luma pixel `i` spans `[i, i + 1)`, chroma sample `(j, k)` covers luma columns
/// `2j, 2j + 1` and rows `2k, 2k + 1`, and sits at the point given on each variant. A fit pass samples chroma at
/// that point; reading every layout as [`Siting::Center`] shifts colour by up to half a luma pixel.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Siting {
    /// Between the two columns and the two rows: `(2j + 1, 2k + 1)`. JPEG and MPEG-1.
    Center,
    /// On the left column's centre, between the two rows: `(2j + 0.5, 2k + 1)`. MPEG-2, H.264 and H.265 by default.
    Left,
    /// On the top-left luma sample's centre: `(2j + 0.5, 2k + 0.5)`. BT.2020 and HDR video.
    TopLeft,
}

/// Where the colour facts came from. A fact with a source, so a wrong colour can be traced to who said it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Stated {
    /// The decoder or capture device reported them for this stream.
    Reported,
    /// The stream carried none; these are what its codec's specification says to assume.
    CodecDefault,
}

/// The colour facts of a YUV surface.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Yuv {
    pub matrix: Matrix,
    pub range: Range,
    pub siting: Siting,
    pub stated: Stated,
}

/// Rows for red, green and blue. Each is `[y, u, v, 1]` weights over samples read as 0 to 1 (an 8-bit sample over
/// 255), giving RGB in 0 to 1 before any clamp.
pub type ToRgb = [[f32; 4]; 3];

impl Yuv {
    /// The matrix a fit pass applies to this surface's samples. One owner of the coefficients: every backend's
    /// kernel takes this, none writes its own.
    pub fn to_rgb(self) -> ToRgb {
        let (kr, kb) = self.matrix.weights();
        let kg = 1.0 - kr - kb;
        // Samples arrive as value/255. Luma maps to 0..1 and chroma to -0.5..0.5 by a scale and a zero point.
        let (luma_scale, luma_zero, chroma_scale) = match self.range {
            Range::Limited => (255.0 / 219.0, 16.0 / 255.0, 255.0 / 224.0),
            Range::Full => (1.0, 0.0, 1.0),
        };
        let chroma_zero = 128.0 / 255.0;
        let red_v = 2.0 * (1.0 - kr);
        let blue_u = 2.0 * (1.0 - kb);
        let green_u = -2.0 * kb * (1.0 - kb) / kg;
        let green_v = -2.0 * kr * (1.0 - kr) / kg;
        let row = |u: f64, v: f64| {
            let (u, v) = (u * chroma_scale, v * chroma_scale);
            [
                luma_scale as f32,
                u as f32,
                v as f32,
                (-luma_scale * luma_zero - (u + v) * chroma_zero) as f32,
            ]
        };
        [row(0.0, red_v), row(green_u, green_v), row(blue_u, 0.0)]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn yuv(matrix: Matrix, range: Range) -> Yuv {
        Yuv { matrix, range, siting: Siting::Center, stated: Stated::Reported }
    }

    fn rgb(to_rgb: ToRgb, sample: [u8; 3]) -> [f32; 3] {
        let [y, u, v] = sample.map(|value| f32::from(value) / 255.0);
        to_rgb.map(|row| row[0] * y + row[1] * u + row[2] * v + row[3])
    }

    fn near(got: [f32; 3], want: [f32; 3]) {
        for (got, want) in got.iter().zip(want) {
            assert!((got - want).abs() < 2e-3, "{got} is not {want}");
        }
    }

    // what this catches: a range mix-up, the commonest colour bug: limited-range video read as full comes out
    // washed, grey where it is black. The standards' own reference points must land on 0 and 1.
    #[test]
    fn black_and_white_land_on_zero_and_one_in_each_range() {
        for matrix in [Matrix::Bt601, Matrix::Bt709, Matrix::Bt2020] {
            let limited = yuv(matrix, Range::Limited).to_rgb();
            near(rgb(limited, [16, 128, 128]), [0.0; 3]);
            near(rgb(limited, [235, 128, 128]), [1.0; 3]);
            let full = yuv(matrix, Range::Full).to_rgb();
            near(rgb(full, [0, 128, 128]), [0.0; 3]);
            near(rgb(full, [255, 128, 128]), [1.0; 3]);
        }
    }

    // what this catches: the wrong standard's weights (601 read as 709 shifts every saturated colour). Each
    // standard's published 8-bit limited-range code for pure red, green and blue must decode to that primary.
    #[test]
    fn each_standards_primaries_decode_to_themselves() {
        let primaries = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
        let cases = [
            (Matrix::Bt601, [[81, 90, 240], [145, 54, 34], [41, 240, 110]]),
            (Matrix::Bt709, [[63, 102, 240], [173, 42, 26], [32, 240, 118]]),
        ];
        for (matrix, codes) in cases {
            let to_rgb = yuv(matrix, Range::Limited).to_rgb();
            for (code, primary) in codes.into_iter().zip(primaries) {
                let got = rgb(to_rgb, code);
                for (got, want) in got.iter().zip(primary) {
                    // 8-bit codes are rounded, so a primary decodes to within one code step.
                    assert!((got - want).abs() < 0.012, "{matrix:?} {code:?}: {got} is not {want}");
                }
            }
        }
    }

    // what this catches: a coefficient typed wrong. The limited-range BT.601 matrix is the one every video text
    // prints (1.164, 1.596, -0.392, -0.813, 2.017).
    #[test]
    fn limited_bt601_is_the_textbook_matrix() {
        let m = yuv(Matrix::Bt601, Range::Limited).to_rgb();
        near([m[0][0], m[0][2], m[2][1]], [1.164, 1.596, 2.017]);
        near([m[1][1], m[1][2], m[0][1]], [-0.392, -0.813, 0.0]);
    }
}
