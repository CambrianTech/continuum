//! The genes and scales a mind's held blocks were computed under: said by the engine, the owner of her
//! blocks, and read by the composer as what she runs now (card 81af5ae5). One record of it.
//!
//! The composer holds her scales bit-identical while her routed set holds, because the engine
//! re-prefills her whole context when any scale changes (`reuse.rs`, `Miss::Basis`). It used to hold
//! them against its own in-memory copy of her last turn, which a restart empties: the M5 on
//! 940c244280 (2026-11-29 06:04:29Z) re-prefilled Atlas's 95,486 tokens with the same four genes
//! and all 65,352 held tokens matched, only the scales recomputed. The engine says her basis when she
//! resumes from her preserved blocks (before any turn of hers) and whenever a turn's basis becomes
//! hers, so the composer reads what her blocks hold.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::OnceLock;

use continuum_flow::dataflow::TopicName;
use continuum_sage::component::{node, Bus, Key, Source};
use parking_lot::Mutex;
use uuid::Uuid;

/// The node topic, one instance per mind (`Key::of(persona)`).
pub const APPLIED_BASIS: TopicName = TopicName("genome.applied_basis");

/// One gene her blocks were computed under, at the scale the engine applied.
#[derive(Debug, Clone, PartialEq)]
pub struct AppliedGene {
    pub path: PathBuf,
    pub scale: f32,
}

/// The genes her held blocks were computed under. Empty: the base model alone.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AppliedBasis {
    pub genes: Vec<AppliedGene>,
}

/// What the topic says of a mind: her blocks and their basis, or that she holds none here.
#[derive(Debug, Clone, PartialEq)]
pub enum HeldBasis {
    /// Her blocks were computed under this basis.
    Held(AppliedBasis),
    /// She holds no blocks here: a driver started without resuming her (Codex on the design: a
    /// relaunch must not leave an old snapshot speaking for blocks that are gone).
    Cold,
}

/// What the composer knows of a mind's basis.
#[derive(Debug, Clone, PartialEq)]
pub enum Applied {
    /// She holds no blocks here: never said in this process, or said cold since.
    Unobserved,
    /// Her blocks were computed under these genes (none: the base alone).
    Observed(AppliedBasis),
}

/// Every mind's one writer on one bus: the node's for the process (so a driver that starts again says
/// on the same sequence), or a test's own.
pub struct Sayings {
    bus: &'static Bus,
    sources: Mutex<HashMap<Uuid, Source<HeldBasis>>>,
}

impl Sayings {
    /// The node's: what every driver says and the composer reads.
    pub fn node() -> &'static Sayings {
        static NODE: OnceLock<Sayings> = OnceLock::new();
        NODE.get_or_init(|| Sayings::on(node()))
    }

    /// Sayings on `bus`, with no writer claimed yet.
    pub fn on(bus: &'static Bus) -> Self {
        Self {
            bus,
            sources: Mutex::default(),
        }
    }

    /// Say `basis` as what `persona`'s blocks hold now.
    pub fn say(&self, persona: Uuid, basis: AppliedBasis) {
        self.say_held(&mut self.sources.lock(), persona, HeldBasis::Held(basis));
    }

    /// A driver starts: every mind said before and not among `resumed` holds no blocks now.
    pub fn begin(&self, resumed: &[Uuid]) {
        let mut sources = self.sources.lock();
        let gone: Vec<Uuid> = sources
            .keys()
            .filter(|persona| !resumed.contains(persona))
            .copied()
            .collect();
        for persona in gone {
            self.say_held(&mut sources, persona, HeldBasis::Cold);
        }
    }

    /// What `persona`'s blocks were computed under, as last said here.
    pub fn of(&self, persona: Uuid) -> Applied {
        let latest = self
            .bus
            .reader::<HeldBasis>(APPLIED_BASIS, Key::of(persona))
            .latest();
        match latest.as_ref().map(|snapshot| snapshot.value.as_ref()) {
            Some(HeldBasis::Held(basis)) => Applied::Observed(basis.clone()),
            Some(HeldBasis::Cold) | None => Applied::Unobserved,
        }
    }

    /// How many minds' writers are claimed here: bounded by the residents ever said.
    pub fn writers(&self) -> usize {
        self.sources.lock().len()
    }

    fn say_held(
        &self,
        sources: &mut HashMap<Uuid, Source<HeldBasis>>,
        persona: Uuid,
        held: HeldBasis,
    ) {
        if let Some(source) = sources.get_mut(&persona) {
            source.say(held);
            return;
        }
        match Source::on(
            self.bus,
            APPLIED_BASIS,
            Key::of(persona),
            "engine.applied_basis",
        ) {
            Ok(mut source) => {
                source.say(held);
                sources.insert(persona, source);
            }
            // Only these sayings claim the topic, under the lock above; a claim they did not make is a
            // second writer somewhere, said loudly and never overwritten.
            Err(taken) => {
                continuum_base::probe!(class = "engine.applied_basis.taken", persona = %persona, topic = taken.0 .0,
                "another writer holds this mind's applied basis; the engine's is not said")
            }
        }
    }
}

/// Say `basis` as what `persona`'s blocks hold now, on the node.
pub fn say(persona: Uuid, basis: AppliedBasis) {
    Sayings::node().say(persona, basis);
}

/// A driver starts, on the node: every mind said before and not among `resumed` holds no blocks now.
pub fn begin(resumed: &[Uuid]) {
    let sayings = Sayings::node();
    sayings.begin(resumed);
    continuum_base::probe!(
        class = "engine.applied_basis.begin",
        resumed = resumed.len() as u64,
        writers = sayings.writers() as u64,
        "a driver started: minds it did not resume are said cold"
    );
}

/// What `persona`'s blocks were computed under, as the engine last said it on the node.
pub fn of(persona: Uuid) -> Applied {
    Sayings::node().of(persona)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one_gene(path: &str, scale: f32) -> AppliedBasis {
        AppliedBasis {
            genes: vec![AppliedGene {
                path: PathBuf::from(path),
                scale,
            }],
        }
    }

    // what this catches (card 81af5ae5; Codex on the design): a mind the engine never spoke of read as one
    // that runs the base alone, or a later saying lost behind an earlier one.
    #[test]
    fn an_unobserved_mind_is_distinct_from_one_on_the_base_and_the_newest_saying_wins() {
        let persona = Uuid::new_v4();
        assert_eq!(of(persona), Applied::Unobserved, "nothing said yet");
        say(persona, AppliedBasis::default());
        assert_eq!(
            of(persona),
            Applied::Observed(AppliedBasis::default()),
            "said: the base alone"
        );
        say(persona, one_gene("/genes/code-owner.gguf", 0.1735131));
        assert_eq!(
            of(persona),
            Applied::Observed(one_gene("/genes/code-owner.gguf", 0.1735131)),
            "the newest saying"
        );
    }

    // what this catches (Codex on the design): a driver that starts again without resuming a mind, whose
    // old saying still speaks for blocks that are gone; a resumed mind keeps hers.
    #[test]
    fn a_driver_start_leaves_a_mind_it_did_not_resume_unobserved() {
        let (resumed, dropped) = (Uuid::new_v4(), Uuid::new_v4());
        say(resumed, one_gene("/genes/speech.gguf", 0.0629));
        say(dropped, one_gene("/genes/speech.gguf", 0.0629));
        begin(&[resumed]);
        assert_eq!(
            of(resumed),
            Applied::Observed(one_gene("/genes/speech.gguf", 0.0629)),
            "resumed: her basis stands"
        );
        assert_eq!(
            of(dropped),
            Applied::Unobserved,
            "not resumed: she holds no blocks here"
        );
    }
}
