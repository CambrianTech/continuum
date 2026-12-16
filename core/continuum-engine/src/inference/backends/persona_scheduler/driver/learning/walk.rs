//! Reprice the actual tile on the existing driver after prefill. The elastic grant
//! can change in either direction. A linear row estimate cannot price the native graph.
use super::*;

/// The stream and geometry that reached the backward pass together.
pub(super) struct AttachedWalk {
    pub(super) mind: MindId,
    pub(super) lesson: LessonRows,
    pub(super) limit: WalkLimit,
    pub(super) consumer: String,
}

impl Driver<'_, '_> {
    pub(super) fn walk_attached(&mut self, attached: AttachedWalk, seated: &Seated<'_>, admission: Box<dyn ReplyAdmission>, go_on: &mut dyn FnMut() -> bool) -> (StepOutcome, Option<Arc<str>>) {
        let AttachedWalk { mind, lesson, mut limit, consumer } = attached;
        let refused = |why: String| (StepOutcome::Refused { why: why.into() }, None);
        let free = self.on_board.walk_room(&consumer);
        if limit.tile != seated.tile.measured || free.is_none_or(|bytes| bytes < seated.walk_bytes.get() as u64) {
            let Some(host_bytes) = free.and_then(|bytes| usize::try_from(bytes).ok()).and_then(NonZeroUsize::new) else {
                return (StepOutcome::Unchanged, None);
            };
            let mut walk = WalkMeasure { lesson, tile: limit.tile, host_bytes };
            loop {
                let (_, mut workspace) = match self.engine.measure_shadow(mind, seated.shadow, walk) {
                    Ok(rows) => rows,
                    Err(why) => return refused(why.to_string()),
                };
                let Some(quote) = take_walk_quote(&mut workspace) else {
                    return refused("missing native walk host measurement".into());
                };
                let grant = seated.tile.device_bytes;
                let smaller = smaller_for_grant(walk, grant, &workspace);
                continuum_base::probe!(class = "learning.walk.priced", seat = %seated.seat.0, tile = walk.tile.get(),
                    grant = grant, host = quote.get(), shrinking = smaller.is_some(), "native cost under the elastic grant");
                match smaller {
                    Some(next) => walk = next,
                    None => {
                        limit = WalkLimit { tile: walk.tile, walk_bytes: quote };
                        break;
                    }
                }
            }
        }
        let Some(guard) = self.on_board.try_walk(&consumer, limit.walk_bytes.get() as u64) else {
            return (StepOutcome::Unchanged, None);
        };
        let admission = Box::new(WalkAdmission { inner: admission, _guard: guard });
        continuum_base::probe!(class = "learning.walk.limit", seat = %seated.seat.0, tile = limit.tile.get(), requested = seated.tile.requested.get(),
            measured = seated.tile.measured.get(), device_bytes = seated.tile.device_bytes,
            quoted = seated.walk_bytes.get(), free = ?free, limit = limit.walk_bytes.get(), "host bytes charged for this walk");
        let reply = match self.engine.active_mut() {
            Some(bound) => reply_for(mind, bound.parts().tokens.tokens(), seated.rendered, limit),
            None => return refused("nothing was bound after reaching the lesson's context".into()),
        };
        let Some(reply) = reply else {
            return refused("the lesson has no reply past its context".into());
        };
        let stepping = std::time::Instant::now();
        let outcome = match self.engine.learn_active(seated.shadow, &reply, admission, go_on) {
            Ok(Finished::Learned { steps, loss, .. }) => (StepOutcome::Learned { steps, loss }, None),
            Ok(Finished::Unchanged { .. }) => (StepOutcome::Unchanged, None),
            Ok(Finished::Uncertain { steps, .. }) => (StepOutcome::Uncertain { steps }, None),
            Ok(Finished::Failed { refusal, .. }) => {
                (StepOutcome::Refused { why: "her restoration was not confirmed: the seat is quarantined".into() }, Some(refusal.to_string().into()))
            }
            Err((refusal, _admission)) => refused(refusal.to_string()),
        };
        self.learning.optimized = Some(stepping.elapsed());
        outcome
    }
}

/// Follows the native reply through completion or quarantine, independent of
/// the seat lifetime. Device workspace remains under its original admission.
struct WalkAdmission {
    inner: Box<dyn ReplyAdmission>,
    _guard: crate::resources::LeaseGuard,
}

impl ReplyAdmission for WalkAdmission {
    fn workspace(&self, buffer: llama::BufferType, required: u64, held: u64) -> bool {
        self.inner.workspace(buffer, required, held)
    }
}

pub(super) struct WalkLimit {
    pub(super) tile: std::num::NonZeroU32,
    pub(super) walk_bytes: NonZeroUsize,
}

impl WalkLimit {
    pub(super) fn within(tile: std::num::NonZeroU32, quote: NonZeroUsize, free: Option<u64>) -> Option<Self> {
        let available = free?.min(quote.get() as u64);
        Some(Self { tile, walk_bytes: NonZeroUsize::new(available as usize)? })
    }
}

#[test]
fn one_row_still_reprices_host_checkpoints() {
    let tile = std::num::NonZeroU32::MIN;
    let quote = NonZeroUsize::MIN.saturating_add(99);
    let limit = |free| WalkLimit::within(tile, quote, free).map(|walk| walk.walk_bytes.get());
    assert_eq!(limit(Some(12)), Some(12));
    // Kimi, 2026-12-15: two different board readings included the same unavailable 33,640,704 bytes.
    for (board, room) in [(23_254_053_644_u64, 23_220_412_940_u64), (22_407_319_892, 22_373_679_188)] {
        let quoted = NonZeroUsize::new(board as usize);
        assert_eq!(quoted.and_then(|q| WalkLimit::within(tile, q, Some(room))).map(|w| w.walk_bytes.get()), Some(room as usize));
    }
    assert_eq!(limit(Some(u64::MAX)), Some(100));
    assert_eq!(limit(Some(0)), None);
    assert_eq!(limit(None), None);
}

fn smaller_for_grant(walk: WalkMeasure, device_bytes: u64, workspace: &[llama::MemoryRow]) -> Option<WalkMeasure> {
    // Only device growth belongs to this grant. The walk has its own host admission.
    let fit = Fit { vram: device_bytes, ram: u64::MAX };
    fit.overshoot(&[workspace]).and_then(|over| smaller_walk(walk, over))
}

#[test]
fn elastic_growth_uses_the_native_price_for_the_new_tile() -> Result<(), &'static str> {
    let n = |v: u32| std::num::NonZeroU32::MIN.saturating_add(v - 1);
    let lesson = LessonRows::new(n(511), n(1471)).ok_or("reply must fit inside lesson")?;
    let walk = WalkMeasure { lesson, tile: n(511), host_bytes: NonZeroUsize::MIN };
    let row = llama::MemoryRow { device: "CUDA0".into(), buffer_type: "CUDA0".into(), role: llama::MemoryRole::SharedComputeGrowth, bytes: 2_825_373_184, host: false };
    let grant = 2_170_227_220;
    let next = smaller_for_grant(walk, grant, std::slice::from_ref(&row)).ok_or("extrapolated grant must be short")?;
    assert_eq!(next.tile, n(255));
    assert_eq!(next.lesson.whole(), n(1471));
    assert_eq!(next.lesson.reply(), n(511));
    assert!(smaller_for_grant(walk, row.bytes, std::slice::from_ref(&row)).is_none());
    let smaller = llama::MemoryRow { bytes: 1_082_990_080, ..row };
    assert!(smaller_for_grant(next, grant, &[smaller]).is_none());
    Ok(())
}
