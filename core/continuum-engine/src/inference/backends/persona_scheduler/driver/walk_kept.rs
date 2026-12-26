//! What of a lesson's walk crosses a stop (IN-PROCESS-LEARNING.md, "Across a stop: what is kept, and the gates").
//!
//! The driver's part: what the walk is bound to as the engine knows it, whether the walk a stop kept resumes under
//! it, and the fill of its last complete frontier after each unit. The memory and the file are
//! `inference::learning::kept`'s; the trainer owns when it is written.

use std::num::NonZeroU32;
use std::sync::Arc;
use std::time::{Duration, Instant};

use continuum_persona_engine::residency::{Basis, Begun};

use super::walk::Walk;
use super::Driver;
use crate::inference::backends::persona_scheduler::lesson::Rendered;
use crate::inference::learning::{Filled, Frontier, Keeping, Keeps, KeptWalk, Plan, WalkBinding, WrittenOff};
use crate::inference::llama_server::pinned_engine;

/// What a told lesson carries across a stop: the walk kept before it, and where this one's frontier is kept.
pub(crate) struct Across {
    /// The lesson rows it was rendered within.
    within: NonZeroU32,
    keeps: Option<Keeps>,
    resume: Option<Resume>,
}

struct Resume {
    from: KeptWalk,
    shadow: Basis,
}

/// What a walk is bound to as the engine alone knows it: every part of a [`WalkBinding`] but the shadow, which is
/// the trainer's to say.
pub(super) struct Bound {
    fork: Basis,
    model: Basis,
    device: Basis,
    lesson: Basis,
    stream: Basis,
    parity: Parity,
}

/// Whether a walk resumed on these allocators is proven to land where an uninterrupted one does (gate 10). The CPU
/// backend is: its adapter digest was equal never stopped, stopped after one, two and three tiles, stopped twice and
/// parked (sage #225 at f18cd58782 and 930f4e33f6, Cormac on the IntelMac, 2026-12-25). A GPU backend differs between
/// two uninterrupted runs, so its proof is a spread, and until that receipt exists its kept walks are read, checked and
/// written off by name, never resumed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Parity {
    Proven,
    Unproven,
}

impl Bound {
    fn under(&self, shadow: Basis) -> WalkBinding {
        WalkBinding { fork: self.fork, model: self.model, device: self.device, lesson: self.lesson, shadow, stream: self.stream }
    }
}

/// How an open walk began.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Began {
    Fresh,
    /// From a kept walk, `units` into it.
    Resumed { units: u32 },
    /// A walk was kept and not resumed: this one learns from its first unit.
    WrittenOff(WrittenOff),
}

/// Where an open walk's frontier goes after each unit, and what it is kept under.
struct Fills {
    memory: Arc<Keeping>,
    under: WalkBinding,
    tile: NonZeroU32,
    within: NonZeroU32,
}

/// An open walk's own account of what crosses a stop.
pub(super) struct Kept {
    fills: Option<Fills>,
    pub(super) began: Began,
    /// Frontiers filled, and units whose frontier was not (a write was reading it, it outgrew its memory, or the
    /// tier refused).
    pub(super) filled: u32,
    pub(super) unfilled: u32,
    /// The Core's time filling, and the last frontier's bytes.
    pub(super) took: Duration,
    pub(super) bytes: u64,
}

impl Across {
    pub(crate) fn of(plan: Plan, keeps: Option<Keeps>) -> Self {
        let within = plan.within();
        let resume = match plan {
            Plan::Priced { .. } => None,
            Plan::Resume { from, shadow } => Some(Resume { from, shadow }),
        };
        Self { within, keeps, resume }
    }

    /// Whether anything of this lesson's walk crosses a stop: only then is its binding read.
    pub(super) fn crosses(&self) -> bool {
        self.keeps.is_some() || self.resume.is_some()
    }

    /// The walk kept before this lesson, when every part it was kept under is `bound`'s; else the part that is not.
    pub(super) fn resumes(&self, bound: &Bound) -> Option<Result<&KeptWalk, WrittenOff>> {
        let Resume { from, shadow } = self.resume.as_ref()?;
        Some(match (bound.under(*shadow).differs(&from.frontier().under), bound.parity) {
            (Some(part), _) => Err(part),
            (None, Parity::Unproven) => Err(WrittenOff::Unproven { units: from.frontier().units }),
            (None, Parity::Proven) => Ok(from),
        })
    }

    /// The open walk's account, from how the tier began its reply.
    pub(super) fn kept(&self, bound: Option<&Bound>, tile: NonZeroU32, resume: &Option<Result<&KeptWalk, WrittenOff>>, begun: &Begun) -> Kept {
        let began = match (resume, begun) {
            (Some(Ok(kept)), Begun::Resumed) => Began::Resumed { units: kept.frontier().units },
            (Some(Err(part)), _) => Began::WrittenOff(*part),
            // handed a block the tier did not resume: native code refused it, or the reply runs untiled
            (Some(Ok(_)), Begun::WrittenOff(_) | Begun::Untiled(_) | Begun::Fresh) => Began::WrittenOff(WrittenOff::Native),
            (None, _) => Began::Fresh,
        };
        let fills = match (self.keeps.as_ref(), bound) {
            (Some(keeps), Some(bound)) => Some(Fills { memory: Arc::clone(&keeps.memory), under: bound.under(keeps.shadow), tile, within: self.within }),
            (None, _) | (Some(_), None) => None,
        };
        Kept { fills, began, filled: 0, unfilled: 0, took: Duration::ZERO, bytes: 0 }
    }
}

impl Kept {
    /// The walk ended, however it ended: nothing of it is written from now on.
    pub(super) fn ended(&self) {
        if let Some(fills) = self.fills.as_ref() {
            fills.memory.ended();
        }
    }

    fn resumed_units(&self) -> u32 {
        match self.began {
            Began::Resumed { units } => units,
            Began::Fresh | Began::WrittenOff(_) => 0,
        }
    }
}

impl Driver<'_, '_> {
    /// What a walk of `rendered` at `tile` is bound to, each part given by its owner: the fork this tree pins, the
    /// model served (its file's path and length), the allocators its weights are on, the lesson's own tokens and tile, and the genes its stream
    /// is computed under.
    pub(super) fn walk_bound(&self, rendered: &Rendered, tile: NonZeroU32, genes: &str) -> Bound {
        let mut held = llama::Held::default();
        // an unreadable context names no allocator: a walk kept under it resumes only where that is still so
        let (allocators, parity) = match self.engine.tier().held(&mut held) {
            Ok(()) => {
                let mut named = Vec::new(); // cold: once a lesson that crosses a stop
                let mut on_cpu = None;
                for buffer in held.buffers().filter(|buffer| buffer.model > 0) {
                    named.extend(allocator(buffer.buffer));
                    on_cpu = Some(on_cpu.is_none_or(|all| all) && buffer.buffer.name().is_ok_and(|name| name == "CPU"));
                }
                (named, if on_cpu == Some(true) { Parity::Proven } else { Parity::Unproven })
            }
            Err(llama::Unaccounted) => (Vec::new(), Parity::Unproven),
        };
        Bound {
            fork: Basis::of(&[pinned_engine().trim().as_bytes()]),
            model: Basis::of(&[self.model_id.as_bytes(), &weights_len(&self.model_id)]),
            device: Basis::of(&[&allocators]),
            lesson: Basis::of(&[bytemuck::cast_slice(&rendered.tokens), &(rendered.reply_from as u64).to_le_bytes(), &tile.get().to_le_bytes()]),
            stream: Basis::of(&[genes.as_bytes()]),
            parity,
        }
    }

    /// After a unit: the walk's frontier, when it moved, into the memory the node granted. Never waits: a write
    /// reading the last one keeps it, and this unit's is not kept.
    pub(super) fn keep_frontier(&mut self, walk: &mut Walk) {
        let units = walk.kept.resumed_units().saturating_add(walk.units);
        let kept = &mut walk.kept;
        let Some(fills) = kept.fills.as_ref() else { return };
        let Some(bytes) = self.engine.learn_keepable() else { return };
        let began = Instant::now();
        let frontier = Frontier { tile: fills.tile, within: fills.within, units, bytes, under: fills.under };
        let filled = fills.memory.fill(frontier, |block| match self.engine.learn_keep(block) {
            Some(Ok(())) => Ok(()),
            Some(Err(refused)) => Err(Some(refused)),
            None => Err(None),
        });
        kept.took += began.elapsed();
        match filled {
            Filled::Kept => {
                kept.filled += 1;
                kept.bytes = bytes.get() as u64;
            }
            Filled::Busy | Filled::Small { .. } | Filled::Failed(_) => kept.unfilled += 1,
        }
    }
}

/// The served file's length, beside its path: a file replaced in place under the same name is other weights. A file
/// that cannot be read names a length no file has, so a walk kept under it resumes only where that is still so.
fn weights_len(path: &str) -> [u8; 8] {
    match std::fs::metadata(path) {
        Ok(file) => file.len().to_le_bytes(),
        Err(_) => [0xff; 8],
    }
}

/// One allocator's name and device, as the backend names them, each ended so two names never run together.
fn allocator(buffer: llama::BufferType) -> Vec<u8> {
    let mut named = Vec::new();
    for part in [buffer.name().ok(), buffer.device().and_then(Result::ok)] {
        // a name that is not UTF-8 names nothing: the binding still differs from any named one
        named.extend(part.into_iter().flat_map(str::bytes));
        named.push(0);
    }
    named
}
