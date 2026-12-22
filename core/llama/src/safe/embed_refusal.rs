//! Why [`Context::embed`](super::Context::embed) gave no vector: its input, its context, its decode, or the
//! vector the model computed. A degenerate vector says which values were wrong, so a zero vector (nothing
//! pooled) and a non-finite one (the compute overflowed or produced NaN) are told apart where they happen
//! (the M5, 2026-12-22: 644 of 1,363 granted recall embeds refused as one undivided "zero / non-finite").

use super::DecodeRefusal;

/// A refused embedding, typed by its cause.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EmbedRefusal {
    #[error("embed: empty token slice")]
    NoTokens,
    #[error("embed: the model reports {0} embedding dimensions")]
    NoDimensions(i32),
    #[error(transparent)]
    Decode(#[from] DecodeRefusal),
    /// `llama_get_embeddings_seq` returned null: the context is not in embedding mode (embeddings and a
    /// pooling type), or nothing was decoded.
    #[error("embed: no pooled vector for the sequence (context not in embedding mode, or nothing decoded)")]
    NotPooled,
    #[error("embed: the model computed a degenerate vector: {0}")]
    Degenerate(Degenerate),
}

/// What made a computed vector unusable, counted over its `dimensions` values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Degenerate {
    /// Some values are NaN or infinite.
    NonFinite { nan: usize, infinite: usize, dimensions: usize },
    /// Every value is finite and the vector's length is zero.
    Zero { dimensions: usize },
}

impl Degenerate {
    /// The vector's L2 norm, or why it has none worth dividing by. Summed in f64 so a finite vector never
    /// reads as degenerate by overflowing the sum of its squares.
    pub(crate) fn norm_of(values: &[f32]) -> Result<f32, Self> {
        let (nan, infinite) = values.iter().fold((0, 0), |(nan, infinite), value| (nan + usize::from(value.is_nan()), infinite + usize::from(value.is_infinite())));
        if nan + infinite > 0 {
            return Err(Self::NonFinite { nan, infinite, dimensions: values.len() });
        }
        let norm = values.iter().map(|value| f64::from(*value) * f64::from(*value)).sum::<f64>().sqrt();
        if norm == 0.0 {
            return Err(Self::Zero { dimensions: values.len() });
        }
        Ok(norm as f32)
    }
}

impl std::fmt::Display for Degenerate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NonFinite { nan, infinite, dimensions } => write!(f, "{nan} NaN and {infinite} infinite of {dimensions} values"),
            Self::Zero { dimensions } => write!(f, "all {dimensions} values zero"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: a zero vector and a NaN/infinite one reported as one undivided failure, so the two
    // causes (nothing pooled, a compute that overflowed) could not be told apart; and a large finite vector
    // read as degenerate because the sum of its squares overflowed f32.
    #[test]
    fn a_degenerate_vector_names_which_values_were_wrong() {
        assert_eq!(Degenerate::norm_of(&[0.0; 4]), Err(Degenerate::Zero { dimensions: 4 }));
        assert_eq!(Degenerate::norm_of(&[1.0, f32::NAN, f32::INFINITY, f32::NAN]), Err(Degenerate::NonFinite { nan: 2, infinite: 1, dimensions: 4 }));
        let large = Degenerate::norm_of(&[3.0e19, 4.0e19]).expect("a finite vector has a norm");
        assert!((large / 5.0e19 - 1.0).abs() < 1e-6, "summed without overflow: {large}");
    }
}
