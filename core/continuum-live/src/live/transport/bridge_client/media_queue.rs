//! One connection's queue onto the bridge's socket, drained by its one pump.
//!
//! Three kinds of entry, in arrival order:
//! - audio and other FIFO media: refused while the oldest waiting one has waited [`MEDIA_STALE_AFTER`], and shed
//!   at the pump if it grew that old in the queue, so a stalled bridge shows as counted drops and nothing stale
//!   is ever written;
//! - video, latest-wins per channel: at most one frame waits for a channel, and a newer one replaces it, so
//!   waiting video is bounded to one frame a channel whatever the bridge does;
//! - what the bridge is OWED (a frame's release, a block's answer): never refused and never shed, because a
//!   dropped release is a slot the bridge can never write again.

use super::MediaFrame;
use parking_lot::Mutex;
use std::collections::{HashMap, VecDeque};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long FIFO media may wait for the socket before newer media is dropped instead of queued behind it. The
/// bound is the staleness itself: the count it replaces (32 frames) was sized as "about a second of mixed PCM
/// chunks and video frames", and a count is a different wait for an audio chunk than for a video frame.
// event-exempt: the bridge process, which can stay connected and stop reading its socket; a dead bridge is the pump's write error, watched first, and only a stalled one reaches this bound
pub(super) const MEDIA_STALE_AFTER: Duration = Duration::from_secs(1);

enum Item {
    Fifo { frame: MediaFrame, queued_at: Instant },
    /// The frame waiting for this channel in the latest table, if a newer one has not been taken already.
    Latest(u16),
    Owed(MediaFrame),
    /// The connection ended: the pump stops.
    End,
}

#[derive(Default)]
struct Shared {
    /// When each waiting FIFO frame was queued, oldest first.
    waiting: Mutex<VecDeque<Instant>>,
    /// The one waiting video frame of each channel.
    latest: Mutex<HashMap<u16, MediaFrame>>,
}

pub(super) struct MediaQueue {
    tx: Sender<Item>,
    shared: Arc<Shared>,
    stale_after: Duration,
}

/// The pump's end of a [`MediaQueue`].
pub(super) struct Queued {
    rx: Receiver<Item>,
    shared: Arc<Shared>,
    stale_after: Duration,
}

/// What became of an offered media frame.
pub(super) enum Offer {
    Queued,
    /// One frame was dropped, and the caller counts it: this one behind a stale queue, or the older frame of its
    /// channel that it replaced.
    Dropped,
    /// The connection ended.
    Closed,
}

/// The next frame to write, and how many stale ones were shed before it.
pub(super) struct Taken {
    pub(super) frame: MediaFrame,
    pub(super) shed: u64,
}

impl MediaQueue {
    /// A queue whose FIFO media may wait `stale_after` ([`MEDIA_STALE_AFTER`] on a connection).
    pub(super) fn new(stale_after: Duration) -> (Self, Queued) {
        let (tx, rx) = channel();
        let shared = Arc::new(Shared::default());
        (Self { tx, shared: Arc::clone(&shared), stale_after }, Queued { rx, shared, stale_after })
    }

    fn send(&self, item: Item) -> Offer {
        match self.tx.send(item) {
            Ok(()) => Offer::Queued,
            Err(_) => Offer::Closed,
        }
    }

    /// Queue a media frame in order, unless the oldest one waiting has already waited the bound.
    pub(super) fn offer(&self, frame: MediaFrame) -> Offer {
        let queued_at = Instant::now();
        {
            let mut waiting = self.shared.waiting.lock();
            if waiting.front().is_some_and(|oldest| queued_at.duration_since(*oldest) >= self.stale_after) {
                return Offer::Dropped;
            }
            waiting.push_back(queued_at);
        }
        self.send(Item::Fifo { frame, queued_at })
    }

    /// Queue `channel`'s newest video frame in place of the one still waiting for it, if any.
    pub(super) fn offer_latest(&self, channel: u16, frame: MediaFrame) -> Offer {
        let replaced = self.shared.latest.lock().insert(channel, frame).is_some();
        if replaced {
            // its place in the order is the replaced frame's, already queued
            return Offer::Dropped;
        }
        self.send(Item::Latest(channel))
    }

    /// Queue a frame the bridge is owed. Never refused for room and never shed. False when the connection ended:
    /// the bridge retires that connection's blocks on its side.
    pub(super) fn owe(&self, frame: MediaFrame) -> bool {
        matches!(self.send(Item::Owed(frame)), Offer::Queued)
    }

    /// Stop the pump. Whatever is still queued is never written.
    pub(super) fn close(&self) {
        self.send(Item::End);
    }
}

impl Queued {
    /// The next frame to write, waiting for one. `None` when the connection ended.
    pub(super) fn recv(&self) -> Option<Taken> {
        let mut shed = 0;
        loop {
            let frame = match self.rx.recv().ok()? {
                Item::End => return None,
                Item::Owed(frame) => Some(frame),
                Item::Latest(channel) => self.shared.latest.lock().remove(&channel),
                Item::Fifo { frame, queued_at } => {
                    self.shared.waiting.lock().pop_front();
                    let fresh = queued_at.elapsed() < self.stale_after;
                    shed += u64::from(!fresh);
                    fresh.then_some(frame)
                }
            };
            if let Some(frame) = frame {
                return Some(Taken { frame, shed });
            }
        }
    }

    /// Every frame queued so far, stale or not, without waiting.
    #[cfg(test)]
    pub(super) fn drain(&self) -> Vec<MediaFrame> {
        self.rx
            .try_iter()
            .filter_map(|item| match item {
                Item::Fifo { frame, .. } | Item::Owed(frame) => Some(frame),
                Item::Latest(channel) => self.shared.latest.lock().remove(&channel),
                Item::End => None,
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use continuum_bridge_protocol::MediaKind;

    fn frame(kind: MediaKind, mark: u8) -> MediaFrame {
        MediaFrame::new(kind, 1, None, vec![mark], "test")
    }

    // what this catches: a release lost because media filled the queue (a slot the bridge could never write
    // again), stale media written late, or media no longer bounded. With a frame already waiting its bound
    // (zero here) a new media frame is refused; what the bridge is owed still queues and is what the pump
    // takes next, the stale frame shed before it and counted; after `close` nothing more is taken or queued.
    #[test]
    fn stale_media_is_refused_and_shed_and_what_the_bridge_is_owed_is_neither() {
        let (queue, queued) = MediaQueue::new(Duration::ZERO);
        assert!(matches!(queue.offer(frame(MediaKind::AudioPcm, 1)), Offer::Queued));
        assert!(matches!(queue.offer(frame(MediaKind::AudioPcm, 2)), Offer::Dropped));
        assert!(queue.owe(frame(MediaKind::VideoBlockRelease, 3)));

        let taken = queued.recv().map(|taken| (taken.frame.payload, taken.shed));
        assert_eq!(taken, Some((vec![3], 1)), "the stale frame is shed, the release is written");
        assert!(matches!(queue.offer(frame(MediaKind::AudioPcm, 4)), Offer::Queued), "the shed frame no longer waits");

        queue.close();
        assert!(queued.recv().is_none(), "the frame queued before the end is not written");
        drop(queued);
        assert!(matches!(queue.offer(frame(MediaKind::AudioPcm, 5)), Offer::Closed));
        assert!(!queue.owe(frame(MediaKind::VideoBlockRelease, 6)));
    }

    // what this catches: video piling up behind a stalled bridge (a second of RGBA is hundreds of megabytes).
    // A channel has at most one waiting frame: a newer one replaces it, counted as a drop, and the pump writes
    // the newest once; another channel's frame is its own.
    #[test]
    fn a_channel_has_one_waiting_video_frame_and_it_is_the_newest() {
        let (queue, queued) = MediaQueue::new(MEDIA_STALE_AFTER);
        assert!(matches!(queue.offer_latest(1, frame(MediaKind::VideoRgba, 1)), Offer::Queued));
        assert!(matches!(queue.offer_latest(1, frame(MediaKind::VideoRgba, 2)), Offer::Dropped));
        assert!(matches!(queue.offer_latest(2, frame(MediaKind::VideoRgba, 3)), Offer::Queued));
        let written: Vec<Vec<u8>> = queued.drain().into_iter().map(|frame| frame.payload).collect();
        assert_eq!(written, [vec![2], vec![3]]);
    }
}
