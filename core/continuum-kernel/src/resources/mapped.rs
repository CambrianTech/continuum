//! What this process holds of the files it maps, measured as a SAGE component at a cadence its own cost sets.
//!
//! The footprint (`continuum_host::process_usage::footprint`) excludes mapped files as the page cache's. That
//! is false once a device wires the mapping: Metal's no-copy buffers over the weights and each mind's storage
//! keep them resident, so on the M5 (2026-12-09 18:13:58Z, build 9a1bcc407f) the account read the core's own
//! as 8.75 GB beside an RSS of 27.5 GiB, and 30.2 GiB of mapped weights and storage as another process's.
//!
//! Reading residency costs time per resident page: 66-73 ms for the M5 core's 30.9 GB (Fable, 18:33Z), 65-68
//! ms for IntelMac's 2.8 GB. So it never runs inline in a poll. This part hears each host memory frame and
//! walks again only when its last walk's measured cost fits [`DUTY`] of one core; the walk runs off its
//! worker. Each walk is published with its own instant (`resources/mapped`) and kept as the latest reading
//! for the ledger, which carries it beside `ours` without relabelling either instant.

use std::num::NonZeroUsize;
use std::time::{Duration, Instant};

use continuum_base::time::Stamped;
use continuum_flow::dataflow::{Event, Publisher, TopicName};
use continuum_flow::Qos;
use continuum_host::process_usage::MappedFile;
use continuum_sage::component::{Component, Ctx, Key, Owner, Urgency, Wiring};

use super::observed::Observed;
use crate::system_resources::memory_pressure::{HostFrame, HOST_MEMORY};

/// One walk of this process's mapped files: each file's resident bytes, their sum, what the walk cost and
/// the instant it began.
pub const MAPPED: TopicName = TopicName("resources/mapped");

/// The share of one core a walk may take, as the inverse of the wait after it: a walk that took 66 ms
/// (the M5) runs again 6.6 s later at the earliest. Fable and Cormac's bar for this reading (2026-12-09),
/// a measurement's cost against the decisions it informs, which change on the scale of a mind's load.
pub const DUTY: u32 = 100;

/// One walk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MappedFrame {
    pub files: Vec<MappedFile>,
    pub resident: u64,
    pub took: Duration,
    pub observed: Observed,
}

/// The latest walk as the ledger reads it: each file's resident bytes, their sum, and its own instant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MappedReading {
    pub files: std::sync::Arc<[MappedFile]>,
    pub resident: u64,
    pub observed: Observed,
}

static LATEST: parking_lot::Mutex<Option<MappedReading>> = parking_lot::const_mutex(None);

/// The latest walk, or `None` before the first (or on an OS with no reading).
pub fn latest() -> Option<MappedReading> {
    LATEST.lock().clone()
}

/// Whether a walk is due at `now`, given when the last one began and what it took.
fn due(last: Option<(Instant, Duration)>, now: Instant) -> bool {
    last.is_none_or(|(began, took)| now.saturating_duration_since(began) >= took.saturating_mul(DUTY))
}

/// What wakes it: a host memory frame, or a walk coming back.
pub enum Wake {
    Frame,
    Walked { frame: Option<MappedFrame>, began: Instant },
}

impl From<Event<Stamped<HostFrame>>> for Wake {
    fn from(_: Event<Stamped<HostFrame>>) -> Self {
        Wake::Frame
    }
}

struct MappedResidency {
    said: Publisher<MappedFrame>,
    /// When the last walk began and what it took; `None` before the first.
    last: Option<(Instant, Duration)>,
    walking: bool,
}

impl Component for MappedResidency {
    type Input = Wake;
    const NAME: &'static str = "mapped-residency";
    const QOS: Qos = Qos::Utility;

    fn wire(&self, wiring: &mut Wiring<'_, Self>) {
        // only the newest frame matters: one kept, the rest coalesce
        let node = continuum_sage::component::node();
        wiring.hear_on::<Stamped<HostFrame>>(node, HOST_MEMORY, NonZeroUsize::MIN);
    }

    async fn handle(&mut self, wake: Wake, ctx: &mut Ctx<Self>) {
        match wake {
            Wake::Frame => {
                let began = Instant::now();
                if self.walking || !due(self.last, began) {
                    ctx.need(Urgency::Content);
                    return;
                }
                self.walking = true;
                ctx.need(Urgency::Want);
                let observed = Observed::now();
                ctx.off(
                    move || {
                        continuum_host::process_usage::mapped(std::process::id()).map(|files| {
                            let resident = files.iter().map(|file| file.resident).sum();
                            MappedFrame { files, resident, took: began.elapsed(), observed }
                        })
                    },
                    move |frame| Wake::Walked { frame, began },
                );
            }
            Wake::Walked { frame, began } => {
                self.walking = false;
                // a walk with no reading still costs its time: the next is spaced by it all the same
                self.last = Some((began, frame.as_ref().map_or(began.elapsed(), |frame| frame.took)));
                if let Some(frame) = frame {
                    *LATEST.lock() = Some(MappedReading { files: frame.files.as_slice().into(), resident: frame.resident, observed: frame.observed });
                    continuum_base::probe!(
                        class = "resources.mapped",
                        resident = frame.resident,
                        files = frame.files.len() as u64,
                        took_ms = frame.took.as_millis() as u64,
                        "this process's mapped files, resident now"
                    );
                    ctx.publish(&mut self.said, frame);
                }
                ctx.need(Urgency::Content);
            }
        }
    }
}

/// Start the measurement as one of the node's parts, at boot (SAGE.md: its lifetime is its node's).
pub fn start_on(node: &mut Owner) {
    match node.bus().publisher::<MappedFrame>(MAPPED, Key::ONE) {
        Ok(said) => {
            node.start(MappedResidency { said, last: None, walking: false });
        }
        Err(taken) => continuum_base::probe!(class = "resources.mapped.not_started", topic = taken.0 .0, "the mapped topic is claimed elsewhere; nothing measures mapped files"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: a walk that ran inline on every poll (66 ms of every 2 s on the M5): the next walk
    // waits DUTY times the last one's cost, and the first is due at once.
    #[test]
    fn a_walk_is_due_only_after_its_cost_times_the_duty() {
        let began = Instant::now();
        let took = Duration::from_millis(66);
        assert!(due(None, began), "the first walk is due at once");
        assert!(!due(Some((began, took)), began + took * (DUTY - 1)), "not before DUTY times its cost");
        assert!(due(Some((began, took)), began + took * DUTY), "due once DUTY times its cost has passed");
    }
}
