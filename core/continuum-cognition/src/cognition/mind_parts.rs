//! The parts of a mind that hear her own acts (MIND-PARTS.md §3, §8b): Detectors that turn what she did into facts
//! her other parts hear. Each is a `MindPart` on her bus, started by her `Mind` owner with her senses.

mod empty_act;
pub use empty_act::{EmptyAct, EmptyRun, MIND_EMPTY_RUN};

mod repetition;
pub use repetition::{RepeatRun, Repeated, Repetition, MIND_REPEATING};
