//! The exam of the SET she runs (card 84d7c6ec): her genes as they are served to her, together, against her base alone.
//!
//! The one-gene exam needs a graded family for each correction, and lessons come from her real work, which has none: on
//! 2026-12-28 45 of 45 receipts on one node and 82 of 84 on another said unexaminable, every gene in use among them.
//! The set needs no family of its own: any machine-checked task that none of its genes saw will do.
//!
//! PURE but for reading the genes' files. It decides nothing about a gene: it says what the evidence says, and when the
//! evidence cannot say.

use std::collections::BTreeMap;
use std::path::PathBuf;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;
use uuid::Uuid;

use crate::ai::types::ActiveAdapterRequest;

/// One gene of the set, frozen: the file by its content, the scale as the engine applies it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS, JsonSchema)]
#[ts(export, export_to = "../../../protocol/typescript/genome/examiner/FrozenGene.ts")]
#[serde(rename_all = "camelCase")]
pub struct FrozenGene {
    #[ts(type = "string")]
    pub path: PathBuf,
    /// Lower-case hex sha256 of the file.
    pub sha256: String,
    pub scale: f32,
    /// It runs because nothing could place it, not because the turn is near it.
    #[serde(default)]
    pub unplaced: bool,
    /// The training job's directory, whose request names what it was taught. None: no record of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "string")]
    pub trained_from: Option<PathBuf>,
}

/// Why a set is not the one that was frozen.
#[derive(Debug, thiserror::Error)]
pub enum NotFrozen {
    #[error("a set of no gene is the base: there is nothing to examine")]
    Empty,
    #[error("{} is read: {source}", path.display())]
    Unread { path: PathBuf, source: std::io::Error },
    #[error("{} holds other bytes than the frozen ones", path.display())]
    OtherBytes { path: PathBuf },
    #[error("{} is frozen at a scale that applies nothing or is no number", path.display())]
    NoScale { path: PathBuf },
}

impl FrozenGene {
    /// The gene as the engine is asked for it.
    fn page(&self) -> ActiveAdapterRequest {
        let path = self.path.to_string_lossy().into_owned();
        ActiveAdapterRequest { name: path.clone(), path, domain: String::new(), scale: f64::from(self.scale) }
    }
}

/// That every gene of `genes` still holds the bytes it was frozen with. Blocking: it reads each file whole.
pub fn verify(genes: &[FrozenGene]) -> Result<(), NotFrozen> {
    use sha2::{Digest, Sha256};
    if genes.is_empty() {
        return Err(NotFrozen::Empty);
    }
    for gene in genes {
        if !gene.scale.is_finite() || gene.scale == 0.0 {
            return Err(NotFrozen::NoScale { path: gene.path.clone() });
        }
        let unread = |source| NotFrozen::Unread { path: gene.path.clone(), source };
        let mut hasher = Sha256::new();
        std::io::copy(&mut std::fs::File::open(&gene.path).map_err(unread)?, &mut hasher).map_err(unread)?;
        let held: String = hasher.finalize().iter().map(|byte| format!("{byte:02x}")).collect();
        if held != gene.sha256 {
            return Err(NotFrozen::OtherBytes { path: gene.path.clone() });
        }
    }
    Ok(())
}

/// Whose genome sits a task. Everything else is the same.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, TS, JsonSchema)]
#[ts(export, export_to = "../../../protocol/typescript/genome/examiner/SetArm.ts")]
#[serde(rename_all = "camelCase")]
pub enum SetArm {
    /// Her base alone.
    Base,
    /// The set as it is served to her.
    Set,
    /// The set less its unplaced genes, every other scale as it was.
    PlacedOnly,
}

impl SetArm {
    /// The arms `genes` give: the third only when it differs from the second and from the base.
    pub fn of(genes: &[FrozenGene]) -> Vec<Self> {
        let unplaced = genes.iter().filter(|gene| gene.unplaced).count();
        match unplaced {
            0 => vec![Self::Base, Self::Set],
            n if n == genes.len() => vec![Self::Base, Self::Set],
            _ => vec![Self::Base, Self::Set, Self::PlacedOnly],
        }
    }

    /// The genes she wears in this arm.
    pub fn genome(self, genes: &[FrozenGene]) -> Vec<ActiveAdapterRequest> {
        genes
            .iter()
            .filter(|gene| match self {
                Self::Base => false,
                Self::Set => true,
                Self::PlacedOnly => !gene.unplaced,
            })
            .map(FrozenGene::page)
            .collect()
    }
}

/// The order `arms` sit task `nth` in: each arm is first, second and last in turn, so none always meets a warm engine or
/// a busy hour.
pub fn order(arms: &[SetArm], nth: usize) -> Vec<SetArm> {
    let mut order = arms.to_vec();
    if !order.is_empty() {
        let by = nth % order.len();
        order.rotate_left(by);
    }
    order
}

/// How a task is known to be new to the set.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, TS, JsonSchema)]
#[ts(export, export_to = "../../../protocol/typescript/genome/examiner/Novelty.ts")]
#[serde(rename_all = "camelCase")]
pub enum Novelty {
    /// Every gene's record names what it was taught, and this is not among it.
    HeldOut,
    /// Not among what any record names, but a gene of the set has no whole record.
    NotKnownSeen,
}

/// One task, sat by every arm. A row is kept only when every arm was graded.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../protocol/typescript/genome/examiner/TaskSat.ts")]
#[serde(rename_all = "camelCase")]
pub struct TaskSat {
    /// The set it is of: a task's name is its own only within one.
    pub set: String,
    pub task: String,
    pub novelty: Novelty,
    /// Whether each arm passed it.
    pub passed: BTreeMap<SetArm, bool>,
}

/// The same tasks under the base and under `arm`, paired.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../protocol/typescript/genome/examiner/Paired.ts")]
#[serde(rename_all = "camelCase")]
pub struct Paired {
    pub both: u32,
    pub neither: u32,
    pub only_with: u32,
    pub only_without: u32,
}

/// What the pairs say of the set against her base.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../protocol/typescript/genome/examiner/SetEffect.ts")]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum SetEffect {
    /// Too few tasks came out differently for any split of them to tell. Not "no effect".
    CannotTell { differed: u32 },
    /// The split is one that chance gives: `chance` of the time as uneven or more.
    NoneSeen { chance: f64 },
    Helps { chance: f64 },
    Harms { chance: f64 },
}

/// A split this unlikely under no effect is called one: two-sided, and two arms are compared with the base, so each is
/// held to half of the usual 1 in 20.
const CALLED_AT: f64 = 0.025;

impl Paired {
    pub fn of<'a>(sat: impl IntoIterator<Item = &'a TaskSat>, arm: SetArm) -> Self {
        let mut pairs = Self::default();
        for task in sat {
            // a row missing an arm was never whole: it pairs nothing
            let (Some(with), Some(without)) = (task.passed.get(&arm), task.passed.get(&SetArm::Base)) else { continue };
            let counted = match (*with, *without) {
                (true, true) => &mut pairs.both,
                (false, false) => &mut pairs.neither,
                (true, false) => &mut pairs.only_with,
                (false, true) => &mut pairs.only_without,
            };
            *counted += 1;
        }
        pairs
    }

    /// The exact two-sided sign test on the tasks that came out differently (McNemar): how often a fair coin splits them
    /// as unevenly or more.
    fn chance(self) -> f64 {
        let (differed, fewer) = (self.only_with + self.only_without, self.only_with.min(self.only_without));
        // each of `differed` coins halves the count of ways. Halved as the count grows, never all at once: half to the
        // power of 1,075 is zero, and a zero read as a chance calls an even split certain
        let (mut ways, mut tail, mut coins) = (1.0f64, 0.0f64, differed);
        for k in 0..=fewer {
            tail += ways;
            ways *= f64::from(differed - k) / f64::from(k + 1);
            while coins > 0 && tail >= 1.0 {
                (ways, tail, coins) = (ways / 2.0, tail / 2.0, coins - 1);
            }
        }
        (2.0 * (0..coins).fold(tail, |tail, _| tail / 2.0)).min(1.0)
    }

    pub fn effect(self) -> SetEffect {
        let differed = self.only_with + self.only_without;
        // were every one of them on one side, could it be called?
        let one_sided = Self { only_with: differed, only_without: 0, ..self };
        if one_sided.chance() > CALLED_AT {
            return SetEffect::CannotTell { differed };
        }
        let chance = self.chance();
        match self.only_with.cmp(&self.only_without) {
            std::cmp::Ordering::Greater if chance <= CALLED_AT => SetEffect::Helps { chance },
            std::cmp::Ordering::Less if chance <= CALLED_AT => SetEffect::Harms { chance },
            _ => SetEffect::NoneSeen { chance },
        }
    }
}

/// A set to examine on a fork of the mind it is served to.
#[derive(Debug, Clone)]
pub struct SetExam {
    pub persona: Uuid,
    pub base_model_id: String,
    pub genes: Vec<FrozenGene>,
    /// Grader-backed sets to draw from, by name.
    pub sets: Vec<String>,
    /// The most tasks to sit.
    pub at_most: std::num::NonZeroU32,
}

/// How far a sitting is.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../protocol/typescript/genome/examiner/Sitting.ts")]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum SetSitting {
    Sitting,
    Finished,
    /// It ended before its last task; the tasks sat before that stand.
    Stopped { why: String },
}

/// The receipt, written as each task is sat: a stop loses the task it was on, never those before it. It changes nothing
/// about a gene.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS, crate::orm::Entity)]
#[ts(export, export_to = "../../../protocol/typescript/genome/examiner/SetExamReceipt.ts")]
#[serde(rename_all = "camelCase")]
#[entity(collection = "genome_set_exam_receipts")]
pub struct SetExamReceipt {
    #[entity(indexed)]
    #[ts(type = "string")]
    pub persona_id: Uuid,
    pub base_model_id: String,
    #[entity(json)]
    pub genes: Vec<FrozenGene>,
    /// Genes with no whole record of what they were taught.
    pub without_record: u32,
    /// Tasks left out because a gene was taught on them.
    pub excluded: u32,
    #[entity(json)]
    pub sat: Vec<TaskSat>,
    #[entity(json)]
    pub sitting: SetSitting,
    #[ts(type = "number")]
    pub began_at_ms: u64,
}

impl SetExamReceipt {
    /// Of `exam`, before its first task.
    pub fn begun(exam: &SetExam, now_ms: u64) -> Self {
        Self {
            persona_id: exam.persona,
            base_model_id: exam.base_model_id.clone(),
            genes: exam.genes.clone(),
            without_record: 0,
            excluded: 0,
            sat: Vec::new(),
            sitting: SetSitting::Sitting,
            began_at_ms: now_ms,
        }
    }

    pub fn takes(&mut self, said: super::SetSaid) {
        match said {
            super::SetSaid::Chosen { without_record, excluded } => (self.without_record, self.excluded) = (without_record, excluded),
            super::SetSaid::Sat(task) => self.sat.push(task),
        }
    }

    /// The pairs of `arm` against her base, over the tasks of `novelty`, or over every one.
    pub fn paired(&self, arm: SetArm, novelty: Option<Novelty>) -> Paired {
        Paired::of(self.sat.iter().filter(|task| novelty.is_none_or(|wanted| task.novelty == wanted)), arm)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gene(name: &str, unplaced: bool) -> FrozenGene {
        FrozenGene { path: name.into(), sha256: String::new(), scale: 0.1, unplaced, trained_from: None }
    }

    fn sat(with: bool, without: bool) -> TaskSat {
        TaskSat { set: "s".into(), task: "t".into(), novelty: Novelty::HeldOut, passed: [(SetArm::Base, without), (SetArm::Set, with)].into() }
    }

    fn split(only_with: u32, only_without: u32) -> Paired {
        Paired { both: 9, neither: 9, only_with, only_without }
    }

    // what this catches: an arm that wears another genome than its name (the base wearing a gene, the unplaced left in),
    // a scale renormalized when a gene leaves, and a third arm sat for nothing.
    #[test]
    fn each_arm_wears_what_it_is_named_for_at_the_scales_it_was_served() {
        let genes = [gene("a", false), gene("b", true), gene("c", false)];
        let worn = |arm: SetArm| arm.genome(&genes).into_iter().map(|g| (g.path, g.scale as f32)).collect::<Vec<_>>();
        assert!(worn(SetArm::Base).is_empty());
        assert_eq!(worn(SetArm::Set).len(), 3);
        assert_eq!(worn(SetArm::PlacedOnly), [("a".to_owned(), 0.1), ("c".to_owned(), 0.1)]);
        assert_eq!(SetArm::of(&genes).len(), 3);
        assert_eq!(SetArm::of(&genes[..1]), [SetArm::Base, SetArm::Set], "none is unplaced");
        assert_eq!(SetArm::of(&genes[1..2]), [SetArm::Base, SetArm::Set], "without them it is the base");
    }

    // what this catches: one arm always sitting first.
    #[test]
    fn each_arm_sits_in_each_place_as_often() {
        let arms = [SetArm::Base, SetArm::Set, SetArm::PlacedOnly];
        for place in 0..3 {
            let mut there: Vec<SetArm> = (0..3).map(|nth| order(&arms, nth)[place]).collect();
            there.sort();
            assert_eq!(there, arms);
        }
    }

    // what this catches: a verdict from too few tasks read as "no effect", tasks both arms passed counted as evidence, and
    // the two directions confused.
    #[test]
    fn the_pairs_say_what_they_can_and_no_more() {
        assert_eq!(split(0, 0).effect(), SetEffect::CannotTell { differed: 0 });
        assert_eq!(split(6, 0).effect(), SetEffect::CannotTell { differed: 6 }, "six on one side is 1 in 32");
        assert_eq!(split(7, 0).effect(), SetEffect::Helps { chance: 0.015625 });
        assert_eq!(split(0, 7).effect(), SetEffect::Harms { chance: 0.015625 });
        assert_eq!(split(5, 5).effect(), SetEffect::NoneSeen { chance: 1.0 });
        assert!(matches!(split(8, 4).effect(), SetEffect::NoneSeen { chance } if (chance - 0.387_695_312_5).abs() < 1e-12));
        // a long sitting (Codex on #6705): 1,099 that differed, one apart, were called with a chance of 0.0
        for (more, fewer) in [(550, 549), (549, 550), (500, 499), (40_000, 40_000)] {
            assert_eq!(split(more, fewer).effect(), SetEffect::NoneSeen { chance: 1.0 }, "{more} and {fewer}");
        }
        assert!(matches!(split(600, 499).effect(), SetEffect::Helps { chance } if (chance - 0.002541611689236497).abs() < 1e-12), "{:?}", split(600, 499).effect());
        assert!(matches!(split(0, 3_000).effect(), SetEffect::Harms { .. }), "all on one side");
        let rows = [sat(true, false), sat(true, true), sat(false, true), sat(false, false)];
        assert_eq!(Paired::of(&rows, SetArm::Set), Paired { both: 1, neither: 1, only_with: 1, only_without: 1 });
        assert_eq!(Paired::of(&rows, SetArm::PlacedOnly), Paired::default(), "an arm that did not sit pairs nothing");
    }

    // what this catches: a gene whose file was trained on or replaced since it was frozen, sat as if it were the same.
    #[test]
    fn a_set_is_sat_only_as_the_bytes_it_was_frozen_with() {
        let dir = tempfile::tempdir().expect("test: dir");
        let path = dir.path().join("gene.gguf");
        std::fs::write(&path, b"abc").expect("test: a file");
        let frozen = FrozenGene {
            path: path.clone(),
            sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad".into(),
            ..gene("", false)
        };
        assert!(verify(std::slice::from_ref(&frozen)).is_ok());
        assert!(matches!(verify(&[]), Err(NotFrozen::Empty)));
        assert!(matches!(verify(&[FrozenGene { scale: 0.0, ..frozen.clone() }]), Err(NotFrozen::NoScale { .. })));
        std::fs::write(&path, b"abd").expect("test: other bytes");
        assert!(matches!(verify(&[frozen]), Err(NotFrozen::OtherBytes { .. })));
    }
}
