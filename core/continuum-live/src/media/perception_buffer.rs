//! `PerceptionBuffer` — the non-blocking, room-as-NOW hold for live-call perception.
//!
//! One LATEST frame per participant (coalesced — a newer frame REPLACES the old; never a
//! backlog, [[perceive-the-room-as-it-is-now]]). Ingest FIRES the ambient cell warms async
//! and returns immediately; reads return ONLY the cells resolved so far via the
//! `MediaFrame::*_if_ready` twins — the persona NEVER waits, a pending cell is simply absent
//! this tick and bridges in the next ([[command-async-shape-prefer-stream-never-block]]).
//!
//! Each publication has its own history in the receiving mind. Content-addressed derivatives remain shared.
//!
//! This is the buffer under the (next) `MediaPerceptionSource: RagSource`, which delivers
//! these percepts under the flexbox RAG budget so perception never dominates context
//! ([[perception-feedback-must-not-blow-rag]]).

use continuum_flow::dataflow::Reader;
use parking_lot::Mutex;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use super::frame::{FrameDescriber, MediaFrame};
use super::frame_block::{Close, Opening};
use super::image_ops::DestSize;
use super::openings::{ChannelGrant, Openings};
use crate::runtime::SharedCompute;

/// The airc participant identity (peer id) a frame belongs to. Never a parallel
/// call/session id — the room roster is the truth.
pub type ParticipantId = String;

/// A room can host multiple calls. A participant can publish several tracks in each.
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct VideoSource {
    pub room: uuid::Uuid,
    pub call: uuid::Uuid,
    pub participant: Arc<str>,
    pub track: Arc<str>,
}

/// One publication selected for a turn. Carries no bytes and pins no camera slots.
/// Only the registry can turn this observation into a read after checking the audience.
#[derive(Clone, Debug)]
pub struct Observation {
    source: VideoSource,
    surface: continuum_frame::SurfaceDesc,
    admission: continuum_frame_block::Admission,
    opening: Opening,
}

impl Observation {
    /// The opening this view was selected under: what its landing names.
    pub fn opening(&self) -> Opening {
        self.opening
    }

    pub(super) fn grant_in(&self, opened: &super::openings::Openings) -> Option<super::openings::ChannelGrant> {
        let of = super::rings::Publication { activity: self.source.call, channel: Arc::clone(&self.source.track) };
        opened.camera_at(&of, self.opening, self.surface.captured_at).filter(|grant| grant.room() == self.source.room)
    }

    /// A live glance may advance between selection and dispatch. It must
    /// still be a descendant of the selected capture on the same stream.
    fn advances(head: continuum_frame::FrameId, selected: continuum_frame::FrameId) -> bool {
        head.source == selected.source && head.generation == selected.generation && head.seq.0 >= selected.seq.0
    }
    /// Resolve a notice against a view the mind already has. A luma-only
    /// change may prompt a later glance, but cannot stand for exact evidence.
    pub fn matches_sample(&self, sample: &super::noticing::SampleRef, moment: super::CameraMoment) -> bool {
        let id = self.surface.id;
        self.source.call == sample.of.activity
            && self.source.track == sample.of.channel
            && self.opening == sample.opening
            && Self::advances(id, continuum_frame::FrameId { source: sample.source, generation: sample.generation, seq: sample.seq })
            && match moment {
                super::CameraMoment::Exact => sample.full_frame && id.seq == sample.seq && self.surface.captured_at == sample.captured_at,
                super::CameraMoment::Latest => true,
            }
    }

    /// Subscribe to this exact publication without keeping a decoder slot.
    pub fn watch_luma(&self, viewer: uuid::Uuid, room: uuid::Uuid) -> Result<super::luma_ring::LumaWatch<'static>, super::rings::RingRefused> {
        use super::rings::{Ask, Publication, RingRefused};
        if room.is_nil() || self.source.room != room {
            return Err(RingRefused::WrongRoom);
        }
        let of = Publication { activity: self.source.call, channel: Arc::clone(&self.source.track) };
        super::luma_ring::rings().watch(Ask { reader: viewer, of }, self.opening)
    }



    fn at(source: &VideoSource, frame: &MediaFrame) -> Option<Self> {
        let lease = frame.planes()?;
        Some(Self { source: source.clone(), surface: lease.frame().desc, admission: lease.admission(), opening: lease.opening() })
    }

    /// Check current membership before announcing a source. Acquisition checks again.
    pub fn visible_to(&self, viewer: uuid::Uuid) -> bool {
        super::perception_registry::in_audience(self.source.call, viewer) == Some(true)
    }

    pub fn source(&self) -> &VideoSource {
        &self.source
    }

    pub fn surface(&self) -> continuum_frame::SurfaceDesc {
        self.surface
    }
}

/// The MINIMUM spacing between expensive cell-warms (scale + LLM describe) per
/// participant — the perception plane's sample rate, DECOUPLED from the media frame
/// rate. A live call runs 30fps for smooth human video + avatars (the display plane);
/// a persona does NOT need a fresh vision-encode/description 30×/sec. At ~2 Hz the
/// ambient "look" stays current while the LLM-describe cost stays bounded regardless
/// of frame rate ([[multimodal-live-mode-is-a-latency-obsession-cbar-doctrine]],
/// [[avatar-render-is-a-resolution-field-attention-priced]]). Birth default; the
/// governor makes this an attention-priced resolution field later (#173) — a focused
/// persona looks more often, an idle one less.
pub const AMBIENT_WARM_MIN_INTERVAL_MS: u64 = 500;

/// The MAXIMUM staleness — the slow BASELINE floor a participant is re-looked-at even
/// with a dead-static scene and no change signal. "Slow cadence, not NO cadence": an
/// idle observer still refreshes a still participant every few seconds so room-as-now
/// stays true, just coarse. The warm cadence is a BAND — a relevant change (motion /
/// scene-change / YOLO, #192) escalates toward the MIN ceiling; its absence decays to
/// this floor, never to infinity. Attention priority (speaker/actor) shrinks both
/// bounds later (#173).
pub const AMBIENT_WARM_BASELINE_INTERVAL_MS: u64 = 5_000;

/// Mean-luma-delta threshold (0..=255) above which two consecutive frames of a source
/// count as a CHANGE. ~8/255 ≈ 3% average pixel shift — past camera noise, catches real
/// motion / scene / slide changes. The trigger that escalates the warm band; below it the
/// scene is "static" and decays to the baseline floor.
pub const CHANGE_THRESHOLD: u8 = 8;

/// Keep one baseline interval of paired change samples. Under pressure the
/// registry evicts history independently of the current frame.
fn ambient_history() -> usize {
    let pair_ms = 2 * AMBIENT_WARM_MIN_INTERVAL_MS;
    AMBIENT_WARM_BASELINE_INTERVAL_MS.div_ceil(pair_ms).max(2) as usize
}

/// A bounded, per-source sliding window of recent frames — the shared "pre-warmed image
/// cache" for ONE participant. Newest at the FRONT (the head = "latest"); the oldest is
/// evicted past capacity. Frames are `Arc`-backed handles and their derivatives dedup by
/// content-hash on the shared cache, so a ring of K frames is cheap and never duplicates
/// a derivative across viewers. The window is what change-detection (compare consecutive
/// heads) and "what did I miss" read; the head is the room-as-now view.
struct FrameRing {
    binding: continuum_frame_block::delivery::Binding<Option<Opening>>,
    gate: WarmGate,
    /// front = newest, back = oldest.
    frames: VecDeque<MediaFrame>,
    capacity: usize,
}

impl FrameRing {
    fn with_capacity(capacity: usize) -> Self {
        let capacity = capacity.max(1);
        Self {
            binding: continuum_frame_block::delivery::Binding::new(None),
            gate: WarmGate::default(),
            frames: VecDeque::with_capacity(capacity),
            capacity,
        }
    }

    /// Push the newest frame to the front. COALESCE: a re-send of the SAME content as the
    /// current head (identical hash) is a no-op — the head already IS this frame. Evict the
    /// oldest past capacity (room-as-now, bounded).
    ///
    /// Only the head holds a call frame's planes: the frame it replaces keeps its warmed cells and gives its
    /// hold back, so a window of history never pins the producer's slots.
    fn push(&mut self, frame: MediaFrame) {
        self.binding.replace(frame.planes().map(|lease| lease.opening()));
        if self.frames.front().map(|f| f.content_hash()) == Some(frame.content_hash()) {
            return;
        }
        if let Some(head) = self.frames.front_mut() {
            *head = head.released();
        }
        self.frames.push_front(frame);
        while self.frames.len() > self.capacity {
            self.frames.pop_back();
        }
    }

    /// The most-current frame (room-as-now "latest").
    fn head(&self) -> Option<&MediaFrame> {
        self.frames.front()
    }

    /// The last `k` frames, newest first — the sliding-window read.
    fn window(&self, k: usize) -> impl Iterator<Item = &MediaFrame> {
        self.frames.iter().take(k)
    }

    /// RAM held by this ring: the sum of frame source bytes (Arc-shared, but this ring is
    /// the owner that can drop them). The honest footprint perception can reclaim.
    fn resident_bytes(&self) -> u64 {
        self.frames.iter().map(MediaFrame::held_bytes).sum()
    }

    /// Evict oldest frames (from the back) to free ~`want_bytes`, but ALWAYS keep the head
    /// (the room-as-now frame — never blind the persona). Returns bytes actually freed.
    fn evict_oldest(&mut self, want_bytes: u64) -> u64 {
        let mut freed = 0u64;
        while self.frames.len() > 1 && freed < want_bytes {
            if let Some(f) = self.frames.pop_back() {
                freed += f.held_bytes();
            }
        }
        freed
    }
}

/// Per-participant warm-cadence gate. Coalescing the latest frame is unconditional
/// and O(1); only the EXPENSIVE warm (scale + describe) passes through this gate, so
/// a 30fps ingest coalesces 30 frames/sec into one latest but triggers at most
/// ~2 describes/sec, and never stacks a second warm on an unfinished one.
#[derive(Default)]
struct WarmGate {
    /// Monotonic ms of the last warm we launched for this participant.
    last_warm_ms: u64,
    /// False until the first warm — so a participant's first frame warms immediately.
    warmed_once: bool,
    /// Held `true` for the duration of an in-flight warm task; a concurrent observe
    /// that sees it set skips (no stacking a slow describe under a fast stream).
    in_flight: Arc<AtomicBool>,
}

/// A cancelled or unwinding warm releases only its own publication.
struct WarmLease(Arc<AtomicBool>);

impl Drop for WarmLease {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

/// What a persona perceives of ONE participant RIGHT NOW — only the cells that have
/// RESOLVED. Each field holds the cache's `Arc` (zero-copy); `None` = not-ready-this-tick
/// (present the next); `Some(Err(..))` = the cell resolved to a surfaced failure, never a
/// silent placeholder ([[fallbacks-are-illegal-fail-loud]]).
#[derive(Clone, Debug)]
pub struct Percept {
    /// Borrowable now. Does not pin the camera slot or start a derivative.
    pub observation: Option<Observation>,
    pub source: VideoSource,
    pub content_hash: String,
    /// The ambient thumbnail cell (PNG bytes), if resolved.
    pub thumbnail: Option<Arc<Result<Vec<u8>, String>>>,
    /// The description cell (the sensory-bridge text), if resolved.
    pub description: Option<Arc<Result<String, String>>>,
}

impl Percept {
    /// Whether this participant has ANY resolved cell to perceive yet (else it's a known
    /// presence with nothing rendered this tick).
    pub fn has_any(&self) -> bool {
        self.observation.is_some() || self.thumbnail.is_some() || self.description.is_some()
    }
}

/// An à la carte look request — WHICH sources a persona wants to see right now. The PULL
/// side of perception (the persona's explicit ask), distinct from the ambient PUSH (the
/// warm band). "Into their vision à la carte" — the persona composes its own view.
#[derive(Clone, Debug)]
pub enum LookScope {
    /// One participant's most-current frame.
    Source(ParticipantId),
    /// A single publication. A participant may have several cameras and calls.
    Track(VideoSource),
    /// These publications, taken at one moment.
    Among(Vec<VideoSource>),
    /// Every participant's most-current frame — the contact-sheet / gallery.
    Everyone,
}

impl LookScope {
    fn includes(&self, room: uuid::Uuid, source: &VideoSource) -> bool {
        source.room == room && match self {
            Self::Source(id) => source.participant.as_ref() == id.as_str(),
            Self::Track(track) => track == source,
            Self::Among(tracks) => tracks.contains(source),
            Self::Everyone => true,
        }
    }
}

/// The image fidelity of a look. Higher-res is just a different SIZE on the same content
/// hash, so it's compute-once/shared exactly like the thumbnail (a higher-res look another
/// persona already asked for is a cache hit here). `Full` is the raw frame bytes.
#[derive(Clone, Copy, Debug)]
pub enum LookFidelity {
    /// The ambient thumbnail (~480w) — the cheap default.
    Thumbnail,
    /// A specific resolution (higher OR lower than ambient).
    Res(DestSize),
    /// The raw source frame, unscaled.
    Full,
}

/// One satisfied look — the image bytes for a source at the requested fidelity, shared
/// (the frame or derived cache cell owns the bytes). `Err` surfaces a real failure, never a
/// fabricated image ([[fallbacks-are-illegal-fail-loud]]).
#[derive(Clone)]
pub struct LookImage {
    pub source: VideoSource,
    pub content_hash: String,
    pub fidelity: LookFidelity,
    pixels: LookPixels,
}

/// What let a look take one picture: the exact publication, and her grant to it then.
enum Permit {
    Granted(Box<Observation>, ChannelGrant),
    /// A test's frame, which no camera made. It does not exist in a production build.
    #[cfg(any(test, feature = "test-fixtures"))]
    Fixture,
}

impl Permit {
    #[cfg(any(test, feature = "test-fixtures"))]
    fn for_a_fixture() -> Option<Self> {
        Some(Self::Fixture)
    }

    #[cfg(not(any(test, feature = "test-fixtures")))]
    fn for_a_fixture() -> Option<Self> {
        None
    }

    fn same_choice(&self, then: &Self) -> bool {
        match (self, then) {
            (Self::Granted(_, now), Self::Granted(_, then)) => now == then,
            #[cfg(any(test, feature = "test-fixtures"))]
            (Self::Fixture, Self::Fixture) => true,
            #[cfg(any(test, feature = "test-fixtures"))]
            (Self::Granted(..), Self::Fixture) | (Self::Fixture, Self::Granted(..)) => false,
        }
    }
}

/// Keep the existing cache cell alive through the last reader. Neither
/// variant allocates a second buffer to present a common byte slice.
#[derive(Clone)]
enum LookPixels {
    Scaled(Arc<Result<Vec<u8>, String>>),
    Full(super::frame::FullImage),
}

/// Failure of the requested cache form. The cache owns the diagnostic.
#[derive(Debug, thiserror::Error)]
pub enum LookError<'a> {
    #[error("{0}")]
    Scaled(&'a str),
    #[error("{0}")]
    Full(&'a str),
}

impl LookImage {
    pub fn bytes(&self) -> Result<&[u8], LookError<'_>> {
        match &self.pixels {
            LookPixels::Scaled(cell) => cell.as_ref().as_deref().map_err(|why| LookError::Scaled(why)),
            LookPixels::Full(cell) => cell.as_ref().as_ref().map(|(pixels, _)| pixels.as_slice()).map_err(|why| LookError::Full(why)),
        }
    }
}

/// Non-blocking, room-as-now perception hold. One latest frame per airc participant; cells
/// warm async on the shared cache; reads take only what's ready.
pub struct PerceptionBuffer {
    /// One bounded sliding-window ring per participant — the shared pre-warmed store.
    /// The head is the room-as-now frame; the window is the recent history.
    rings: Mutex<HashMap<VideoSource, FrameRing>>,
    /// The ambient forced-look size (~480w default) — the cheap thumbnail cell every tick
    /// warms + reads. Full-res / bigger is the drill-in tool, not the ambient path.
    ambient: DestSize,
    /// Depth of each participant's ring (defaulted from [`ambient_history()`]) — a field
    /// so the governor can deepen a source's window under scrutiny (#173).
    ring_capacity: usize,
    /// The warm cadence BAND, per participant — fields (not call-site constants) so the
    /// governor retunes them per persona as an attention-priced resolution field (#173):
    /// `min` = the ceiling (fastest, under change), `baseline` = the floor / max-staleness
    /// (slowest, static scene). A relevant change escalates toward min; its absence decays
    /// to baseline, never to infinity.
    min_warm_interval_ms: u64,
    baseline_warm_interval_ms: u64,
    /// What she has open, read where she says it ([`Self::opens_by`]): never a copy of it.
    opened: Mutex<Option<Reader<Openings>>>,
}

impl PerceptionBuffer {
    pub fn new(ambient: DestSize) -> Self {
        Self {
            rings: Mutex::new(HashMap::new()),
            ambient,
            ring_capacity: ambient_history(),
            min_warm_interval_ms: AMBIENT_WARM_MIN_INTERVAL_MS,
            baseline_warm_interval_ms: AMBIENT_WARM_BASELINE_INTERVAL_MS,
            opened: Mutex::default(),
        }
    }

    /// Is this source's scene RECENTLY CHANGING? — the real change signal that drives the
    /// warm band (replacing the old `changed = true` placeholder). Compares the two most
    /// recent frames whose luma SIGNATURE has already warmed (the change monitor reads only
    /// ready cells, never awaits): mean-abs delta over [`CHANGE_THRESHOLD`] = changed. Fewer
    /// than two ready signatures (cold start, or signatures still warming) → `true`: assume
    /// changed and ride the MIN ceiling until we can actually tell — safe, never starves.
    /// Cheap: a bounded ring scan + a ~192-byte diff, fine to call per ingest.
    #[cfg(test)]
    fn scene_recently_changed(&self, source: &VideoSource, compute: &SharedCompute) -> bool {
        self.rings
            .lock()
            .get(source)
            .is_none_or(|ring| Self::changed(ring, compute))
    }

    fn changed(ring: &FrameRing, compute: &SharedCompute) -> bool {
        // Newest-first: collect the two most recent READY, OK signatures.
        let mut ready = ring.window(usize::MAX).filter_map(|f| {
            f.signature_if_ready(compute).and_then(|sig| match &*sig {
                Ok(bytes) => Some(bytes.clone()),
                Err(_) => None,
            })
        });
        match (ready.next(), ready.next()) {
            (Some(newest), Some(prev)) => {
                super::image_ops::luma_mean_abs_delta(&newest, &prev) > CHANGE_THRESHOLD
            }
            // Can't tell yet → assume changed (ride the ceiling until a signature warms).
            _ => true,
        }
    }

    /// The warm-cadence DECISION (pure + testable): should this observe launch a cell
    /// warm for `participant` at `now_ms`? Returns the in-flight flag to hold for the
    /// warm's duration when YES; `None` when GATED. The cadence is a BAND, not a switch
    /// ("slow cadence, not NO cadence"):
    /// - Never while one is already in flight (never stack a slow describe under a fast
    ///   stream).
    /// - `changed` (a relevant motion/scene-change/YOLO signal, #192) ESCALATES: warm as
    ///   soon as the MIN ceiling allows.
    /// - Absent change, still warm on the slow BASELINE floor — an idle observer refreshes
    ///   a static participant every few seconds, never zero.
    ///
    /// The 30fps-safety guarantee lives here, separated from the spawn so both branches
    /// (changed→fast, static→slow-floor) are asserted without timing or a runtime.
    fn should_warm(&self, g: &mut WarmGate, now_ms: u64, changed: bool) -> Option<WarmLease> {
        if g.in_flight.load(Ordering::Acquire) {
            return None;
        }
        let elapsed = now_ms.saturating_sub(g.last_warm_ms);
        // First look always; a relevant change escalates to the MIN ceiling; otherwise
        // decay to the slow BASELINE floor (never off).
        let due = !g.warmed_once
            || (changed && elapsed >= self.min_warm_interval_ms)
            || elapsed >= self.baseline_warm_interval_ms;
        if !due {
            return None;
        }
        g.warmed_once = true;
        g.last_warm_ms = now_ms;
        g.in_flight.store(true, Ordering::Release);
        Some(WarmLease(g.in_flight.clone()))
    }

    /// Ingest a frame for `participant`: COALESCE to the latest (room-as-now — a newer frame
    /// replaces the old) UNCONDITIONALLY (an O(1) mutex insert, safe to call at 30fps — the
    /// media/display plane), then FIRE the ambient cell warms (thumbnail + description) on a
    /// spawned task ONLY when the cadence gate opens ([`should_warm`](Self::should_warm)) and
    /// return IMMEDIATELY. Non-blocking — the ingest path never awaits the cells. `now_ms` is
    /// the caller's monotonic clock (substrate passes time in; no `Instant::now` in the media
    /// core). Must be called within a tokio runtime (the live LiveKit ingest path always is).
    pub fn observe(
        &self,
        source: VideoSource,
        frame: MediaFrame,
        compute: Arc<SharedCompute>,
        describer: Option<Arc<dyn FrameDescriber>>,
        mime: &str,
        now_ms: u64,
    ) {
        if frame.planes().is_some() {
            return self.retain_frame(source, frame);
        }
        // The frame and its cadence share a lifetime. Never consult a detached
        // gate after removal or schedule work while holding the map.
        let lease = {
            let mut rings = self.rings.lock();
            let ring = rings
                .entry(source)
                .or_insert_with(|| FrameRing::with_capacity(self.ring_capacity));

            ring.push(frame.clone());
            let changed = Self::changed(ring, &compute);
            let Some(lease) = self.should_warm(&mut ring.gate, now_ms, changed) else {
                return;
            };
            lease
        };

        let ambient = self.ambient;
        let mime = mime.to_string();
        tokio::spawn(async move {
            // Warm the cheap signature FIRST — it's the change monitor's fingerprint that
            // gates future describes; then the thumbnail; then the expensive describe.
            let _ = frame.signature(&compute).await;
            let _ = frame.scaled(&compute, None, ambient).await; // warm ~480w thumbnail
            // the describe reads that thumbnail and may take a model's seconds: it does not hold the planes
            let frame = frame.released();
            if let Some(describer) = describer {
                let _ = frame.description(&compute, describer.as_ref(), &mime).await;
            }
            drop(lease);
        });
    }

    /// Non-blocking projection of one frame into a `Percept` — reads ONLY the cells resolved
    /// so far on the shared cache (the `_if_ready` twins), never awaits, never recomputes.
    /// The single place a frame becomes a percept, shared by the room-as-now read and the
    /// windowed read (compression: one projection).
    fn percept_of(
        &self,
        source: &VideoSource,
        frame: &MediaFrame,
        compute: &SharedCompute,
    ) -> Percept {
        Percept {
            observation: Observation::at(source, frame),
            source: source.clone(),
            content_hash: frame.content_hash().to_string(),
            thumbnail: frame.scaled_if_ready(compute, None, self.ambient),
            description: frame.description_if_ready(compute),
        }
    }

    /// The perception of the room AS IT IS NOW — one `Percept` per participant from each
    /// ring's HEAD, carrying only cells RESOLVED so far. NEVER awaits; a still-warming cell
    /// is simply `None` this tick. This is the GROUPED "everyone at a glance" read (the
    /// human-widget gallery): every source's most-current warm look, shared, zero-copy.
    pub fn current_percepts(&self, room: uuid::Uuid, compute: &SharedCompute) -> Vec<Percept> {
        self.rings
            .lock()
            .iter()
            .filter(|(id, _)| id.room == room)
            .filter_map(|(pid, ring)| ring.head().map(|f| self.percept_of(pid, f, compute)))
            .collect()
    }

    /// The SLIDING-WINDOW read for ONE participant — the last `k` frames as percepts, newest
    /// first (only resolved cells). This is "what changed / what did I miss" over a source's
    /// recent history, off the same shared warm store. Empty if the participant is unknown.
    pub fn window_percepts(
        &self,
        source: &VideoSource,
        k: usize,
        compute: &SharedCompute,
    ) -> Vec<Percept> {
        self.rings.lock().get(source).map_or_else(Vec::new, |ring| {
            ring.window(k)
                .map(|f| self.percept_of(source, f, compute))
                .collect()
        })
    }

    /// à la carte PULL: satisfy a persona's EXPLICIT request for image(s) — of one source or
    /// the whole group, at a chosen fidelity — ASAP. A warm cell returns instant; a cold one
    /// is warmed NOW (compute-once/shared on the content hash, so a higher-res look another
    /// persona already pulled is a cache hit). This is the ONE place perception AWAITS: a
    /// deliberate ask, not the ambient hot path — and it implicitly JUMPS the warm cadence
    /// band (it never consults the ambient gate, it computes-or-hits directly). Unknown source
    /// → empty (never a fabricated look).
    pub async fn look(
        &self,
        viewer: uuid::Uuid,
        room: uuid::Uuid,
        scope: LookScope,
        fidelity: LookFidelity,
        compute: &SharedCompute,
    ) -> Vec<LookImage> {
        let targets = self.heads(|source| scope.includes(room, source));
        let mut out = Vec::with_capacity(targets.len());
        for (source, frame) in targets {
            // A frame outlives the choice that brought it: she may have closed the camera, or left, since.
            let Some(permit) = self.permits(viewer, &source, &frame) else { continue };
            let pixels = match fidelity {
                LookFidelity::Thumbnail => LookPixels::Scaled(frame.scaled(compute, None, self.ambient).await),
                LookFidelity::Res(dest) => LookPixels::Scaled(frame.scaled(compute, None, dest).await),
                LookFidelity::Full => LookPixels::Full(frame.full(compute, "image/*").await),
            };
            // Her choices can change while a view resolves: it is shown only under the choice it was taken by.
            if self.permits(viewer, &source, &frame).is_some_and(|now| now.same_choice(&permit)) {
                let content_hash = frame.content_hash().to_string();
                out.push((permit, LookImage { source, content_hash, fidelity, pixels }));
            }
        }
        // And while the views after it resolved.
        out.retain(|(permit, _)| match permit {
            Permit::Granted(view, grant) => self.granted(viewer, view) == Some(*grant),
            #[cfg(any(test, feature = "test-fixtures"))]
            Permit::Fixture => true,
        });
        out.into_iter().map(|(_, image)| image).collect()
    }

    /// Resolve the publication on this viewer's buffer, without materializing
    /// the gallery. A restarted track or ambiguous publication is never a match.
    pub(super) fn matching_head(&self, sample: &super::noticing::SampleRef, moment: super::CameraMoment) -> Option<Observation> {
        let rings = self.rings.lock();
        let mut matches = rings.iter()
            .filter(|(source, _)| source.call == sample.of.activity && source.track == sample.of.channel)
            .filter_map(|(source, ring)| Observation::at(source, ring.head()?))
            .filter(|view| view.matches_sample(sample, moment));
        let first = matches.next()?;
        matches.next().is_none().then_some(first)
    }

    /// Whether `viewer` has anything to look at in `room` now: a camera whose current frame [`Self::look`] would show
    /// them, by the same membership check. No image is made, and membership is asked outside the ring lock.
    pub fn shows(&self, viewer: uuid::Uuid, room: uuid::Uuid) -> bool {
        let heads: Vec<Option<Observation>> = self.rings.lock().iter()
            .filter(|(source, _)| source.room == room)
            .filter_map(|(source, ring)| ring.head().map(|frame| Observation::at(source, frame)))
            .collect();
        heads.iter().any(|view| view.as_ref().is_none_or(|view| view.visible_to(viewer)))
    }

    /// Take a coherent snapshot of the camera heads for this room. No image
    /// conversion, description or device work runs under the ring lock.
    pub fn observations(&self, room: uuid::Uuid, scope: &LookScope) -> Vec<Observation> {
        let mut views: Vec<_> = self.rings.lock().iter()
            .filter(|(source, _)| scope.includes(room, source))
            .filter_map(|(source, ring)| Observation::at(source, ring.head()?))
            .collect();
        // Stable multimodal prompt order, independent of map iteration.
        views.sort_unstable_by(|a, b| {
            let a = a.source();
            let b = b.source();
            (a.call, &a.participant, &a.track).cmp(&(b.call, &b.participant, &b.track))
        });
        views
    }

    /// Told what she has open, by the part of her that holds it: what a look may take ([`Self::look`]). Nothing is told of a
    /// buffer whose mind has not started, and nothing is open to it.
    pub fn opens_by(&self, opened: Reader<Openings>) {
        *self.opened.lock() = Some(opened);
    }

    /// Her grant to `view`: the camera is open to her in this opening, by a choice that still stands, and she is in its
    /// call. `None` once she closed it, left, stopped, or another publication took its name.
    fn granted(&self, viewer: uuid::Uuid, view: &Observation) -> Option<ChannelGrant> {
        let opened = self.opened.lock().as_ref()?.while_open()?;
        view.grant_in(&opened.value).filter(|grant| super::perception_registry::attendance(view.source.call, viewer) == Some(grant.attendance))
    }

    /// By what `viewer` may see `frame` of `source` now. A frame that names no camera opening has no grant to ask for, so
    /// it is never shown; only a test holds such frames.
    fn permits(&self, viewer: uuid::Uuid, source: &VideoSource, frame: &MediaFrame) -> Option<Permit> {
        let Some(view) = Observation::at(source, frame) else { return Permit::for_a_fixture() };
        let grant = self.granted(viewer, &view)?;
        Some(Permit::Granted(Box::new(view), grant))
    }

    /// The newest frame of each publication `chosen` takes, all at one moment. The rings are free again when this returns:
    /// what a grant asks of other owners is never asked under their lock.
    fn heads(&self, chosen: impl Fn(&VideoSource) -> bool) -> Vec<(VideoSource, MediaFrame)> {
        let rings = self.rings.lock();
        rings.iter().filter(|(source, _)| chosen(source)).filter_map(|(source, ring)| Some((source.clone(), ring.head()?.clone()))).collect()
    }

    /// Every camera `viewer` could look at now, in any activity, in a stable order.
    pub fn sources_for(&self, viewer: uuid::Uuid) -> Vec<VideoSource> {
        let mut heads = self.heads(|_| true);
        heads.retain(|(source, frame)| self.permits(viewer, source, frame).is_some());
        let mut sources: Vec<_> = heads.into_iter().map(|(source, _)| source).collect();
        sources.sort_unstable_by(|a, b| (a.room, a.call, &a.participant, &a.track).cmp(&(b.room, b.call, &b.participant, &b.track)));
        sources
    }

    pub(super) fn withdraw(&self) {
        self.rings.lock().clear();
    }

    pub(super) fn head_planes(&self, view: &Observation, moment: super::CameraMoment) -> Option<(super::frame_block::Lease, continuum_frame_block::delivery::Delivery)> {
        let rings = self.rings.lock();
        let ring = rings.get(view.source())?;
        let lease = ring.head()?.planes()?;
        let matches = match moment {
            super::CameraMoment::Exact => lease.admission() == view.admission,
            super::CameraMoment::Latest => lease.opening() == view.opening && Observation::advances(lease.frame().desc.id, view.surface.id),
        };
        if !matches { return None; }
        Some((lease.clone(), ring.binding.permit(&Some(view.opening))?))
    }

    /// Total RAM held by this buffer's rings (frame source bytes) — the honest footprint
    /// perception owns and can reclaim. Derivatives (thumbnails/descriptions/signatures)
    /// live in the SHARED compute cache, not here, so they are not double-counted.
    pub fn resident_bytes(&self) -> u64 {
        self.rings.lock().values().map(|r| r.resident_bytes()).sum()
    }

    /// Evict oldest ring frames across sources to free ~`want_bytes` (keeping each source's
    /// head — room-as-now). Returns bytes ACTUALLY freed (honest, never over-reports).
    pub fn evict_at_least(&self, want_bytes: u64) -> u64 {
        let mut rings = self.rings.lock();
        let mut freed = 0u64;
        for ring in rings.values_mut() {
            if freed >= want_bytes {
                break;
            }
            freed += ring.evict_oldest(want_bytes - freed);
        }
        freed
    }

    /// Test-only: push a frame directly onto a source's ring without spawning warms — lets
    /// sibling-module tests (e.g. `modules::perception_consumer`) seed known residency.
    #[cfg(any(test, feature = "test-fixtures"))]
    pub fn seed_frame_for_test(&self, source: VideoSource, frame: MediaFrame) {
        self.retain_frame(source, frame);
    }

    /// A native frame is ready for selection. Its producer already supplies luma.
    /// Only a request for another form should touch the derivative cache.
    pub(super) fn retain_frame(&self, source: VideoSource, frame: MediaFrame) {
        self.rings
            .lock()
            .entry(source)
            .or_insert_with(|| FrameRing::with_capacity(self.ring_capacity))
            .push(frame);
    }

    pub(crate) fn close_call(&self, call: uuid::Uuid) {
        self.rings.lock().retain(|id, _| id.call != call);
    }

    /// The track that read `opening` of a publication's block closed: the publication's ring goes if its head
    /// is a frame of that opening. A ring already showing the publication's next opening stays
    /// ([`Close::Stale`]), and so does one whose head is of no block.
    pub(super) fn close_track(&self, call: uuid::Uuid, track: &str, opening: Opening) -> Close {
        let mut outcome = Close::Unshown;
        self.rings.lock().retain(|id, ring| {
            if id.call != call || id.track.as_ref() != track {
                return true;
            }
            let close = opening.closes(ring.head().and_then(MediaFrame::planes).map(|lease| lease.opening()));
            outcome = outcome.max(close);
            close != Close::Ended
        });
        outcome
    }

    /// Release one publication and its warm state.
    pub fn remove(&self, source: &VideoSource) {
        self.rings.lock().remove(source);
    }

    /// Number of participants currently held (for probes/tests).
    pub fn len(&self) -> usize {
        self.rings.lock().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests;
