//! The order a ranked pool is read in.

/// The higher score first, equal ones as they came. A score that is no number (a factor of it was NaN; `RecallScore` says
/// which) comes last.
pub(super) fn best_first(a: f32, b: f32) -> std::cmp::Ordering {
    let worth = |score: f32| if score.is_nan() { f32::NEG_INFINITY } else { score };
    worth(b).total_cmp(&worth(a))
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: a NaN score that compares equal to everything, which is no order: the pool's order then depended on
    // where it stood, and `sort_by` may panic on one.
    #[test]
    fn a_score_that_is_no_number_comes_last() {
        let mut scores = [0.2, f32::NAN, 0.9, 0.5];
        scores.sort_by(|a, b| best_first(*a, *b));
        assert_eq!(scores[..3], [0.9, 0.5, 0.2]);
        assert!(scores[3].is_nan());
    }
}
