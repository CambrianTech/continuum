//! The one queue onto the bridge's socket, drained by the one pump.
//!
//! Media is droppable: while the oldest waiting frame has waited [`MEDIA_STALE_AFTER`], a new one is refused, so
//! a stalled bridge shows as counted drops and never as minutes of stale media. What the bridge is OWED (a frame's release, a block's
//! answer) rides the same queue and is never refused for room: a dropped release is a slot the bridge can never
//! write again. One queue, so one worker writes the socket and the two kinds keep their order.

use super::MediaFrame;
use parking_lot::Mutex;
use std::collections::VecDeque;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long media may wait for the socket before newer media is dropped instead of queued behind it. The bound
/// is the staleness itself: the count it replaces (32 frames) was sized as "about a second of mixed PCM chunks
/// and video frames", and a count is a different wait for an audio chunk than for a video frame.
// event-exempt: the bridge process, which can stay connected and stop reading its socket; a dead bridge is the pump's write error, watched first, and only a stalled one reaches this bound
pub(super) const MEDIA_STALE_AFTER: Duration = Duration::from_secs(1);

/// When each waiting media frame was queued, oldest first.
type Waiting = Arc<Mutex<VecDeque<Instant>>>;

/// The queue of the live connection, if there is one. Replaced on every reconnect; the old pump ends when its
/// sender is dropped.
pub(super) type MediaSlot = Arc<Mutex<Option<MediaQueue>>>;

/// A queued frame, and whether it counts against the depth.
struct Entry {
    frame: MediaFrame,
    droppable: bool,
}

pub(super) struct MediaQueue {
    tx: Sender<Entry>,
    waiting: Waiting,
    stale_after: Duration,
}

/// The pump's end of a [`MediaQueue`].
pub(super) struct Queued {
    rx: Receiver<Entry>,
    waiting: Waiting,
}

/// What became of an offered media frame.
pub(super) enum Offer {
    Queued,
    /// The oldest waiting frame is already stale: this one is dropped, and the caller counts it.
    Full,
    /// The pump is gone.
    Closed,
}

impl MediaQueue {
    /// A queue whose media may wait `stale_after` ([`MEDIA_STALE_AFTER`] on a connection).
    pub(super) fn new(stale_after: Duration) -> (Self, Queued) {
        let (tx, rx) = channel();
        let waiting = Waiting::default();
        (Self { tx, waiting: Arc::clone(&waiting), stale_after }, Queued { rx, waiting })
    }

    /// Queue a media frame unless the oldest one waiting has already waited the bound.
    pub(super) fn offer(&self, frame: MediaFrame) -> Offer {
        let now = Instant::now();
        {
            let mut waiting = self.waiting.lock();
            if waiting.front().is_some_and(|oldest| now.duration_since(*oldest) >= self.stale_after) {
                return Offer::Full;
            }
            waiting.push_back(now);
        }
        match self.tx.send(Entry { frame, droppable: true }) {
            Ok(()) => Offer::Queued,
            Err(_) => Offer::Closed,
        }
    }

    /// Queue a frame the bridge is owed. Never refused for room. False when the pump is gone: the connection
    /// ended, and the bridge retires its blocks on its side.
    pub(super) fn owe(&self, frame: MediaFrame) -> bool {
        self.tx.send(Entry { frame, droppable: false }).is_ok()
    }
}

impl Queued {
    /// The next frame to write, waiting for one. `None` when the queue was replaced or dropped.
    pub(super) fn recv(&self) -> Option<MediaFrame> {
        let entry = self.rx.recv().ok()?;
        if entry.droppable {
            self.waiting.lock().pop_front();
        }
        Some(entry.frame)
    }

    /// Every frame queued so far, without waiting.
    #[cfg(test)]
    pub(super) fn drain(&self) -> Vec<MediaFrame> {
        self.rx.try_iter().map(|entry| entry.frame).collect()
    }
}

/// Queue what the bridge is owed on the live connection's queue. With no connection there is nobody to tell.
pub(super) fn owe(slot: &MediaSlot, frame: MediaFrame) {
    if let Some(queue) = slot.lock().as_ref() {
        queue.owe(frame);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use continuum_bridge_protocol::MediaKind;

    fn frame(kind: MediaKind) -> MediaFrame {
        MediaFrame::new(kind, 1, None, Vec::new(), "test")
    }

    // what this catches: a release lost because media filled the queue (a slot the bridge could never write
    // again), or media no longer bounded. With a frame already waiting its bound (zero here), a new media frame
    // is refused, what the bridge is owed still queues, and draining makes room for media again.
    #[test]
    fn media_is_bounded_by_its_wait_and_what_the_bridge_is_owed_is_not() {
        let (queue, queued) = MediaQueue::new(Duration::ZERO);
        assert!(matches!(queue.offer(frame(MediaKind::AudioPcm)), Offer::Queued));
        assert!(matches!(queue.offer(frame(MediaKind::AudioPcm)), Offer::Full));
        assert!(queue.owe(frame(MediaKind::VideoBlockRelease)));

        assert!(queued.recv().is_some());
        assert!(matches!(queue.offer(frame(MediaKind::AudioPcm)), Offer::Queued));
        assert_eq!(queued.drain().len(), 2, "the release and the media queued after the drain");

        drop(queued);
        assert!(matches!(queue.offer(frame(MediaKind::AudioPcm)), Offer::Closed));
        assert!(!queue.owe(frame(MediaKind::VideoBlockRelease)));
    }
}
