#![cfg(test)]
use super::*;

// what this catches: two shadows under one name. A walk resumes only on the generation and step it was computed on.
#[test]
fn a_shadow_is_its_generation_and_its_steps() {
    let at = |name, steps| Home::of(name, steps, Path::new("/train/g.checkpoint")).shadow;
    assert_eq!(at("g1", 3), at("g1", 3));
    assert_ne!(at("g1", 3), at("g1", 4));
    assert_ne!(at("g1", 3), at("g2", 3));
}

// what this catches: a walk file no reader accepts left in the generation, so every later lesson on it reads and
// refuses the same bytes.
#[test]
fn a_walk_that_cannot_be_read_is_deleted_and_the_lesson_starts_over() {
    let dir = tempfile::tempdir().expect("test: a dir");
    let file = dir.path().join("walk.kept");
    std::fs::write(&file, b"not a walk of any format").expect("test: write");
    assert!(read(dir.path()).is_none());
    assert!(!file.exists(), "deleted: the next lesson finds none");
    assert!(read(dir.path()).is_none(), "and none is no fault");
}

// what this catches: host memory for a walk priced from rows that are not the walk's.
#[test]
fn only_the_walks_own_rows_price_its_frontier() {
    let row = |role, bytes| MemoryRow { device: "CPU".into(), buffer_type: "CPU".into(), role, bytes, host: true };
    assert_eq!(frontier_bytes(&[row(MemoryRole::WalkHost, 700), row(MemoryRole::SharedComputeGrowth, 9_000), row(MemoryRole::WalkHost, 5)]), 705);
    assert_eq!(frontier_bytes(&[]), 0, "an untiled reply has no walk");
}
