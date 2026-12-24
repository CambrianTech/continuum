//! The one queue onto the bridge's socket, drained by the one pump.
//!
//! Media is droppable: past [`MEDIA_QUEUE_DEPTH`] waiting frames a new one is refused, so a stalled bridge shows
//! as counted drops and never as minutes of stale media. What the bridge is OWED (a frame's release, a block's
//! answer) rides the same queue and is never refused for room: a dropped release is a slot the bridge can never
//! write again. One queue, so one worker writes the socket and the two kinds keep their order.

use super::{MediaFrame, MEDIA_QUEUE_DEPTH};
use parking_lot::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;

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
    waiting: Arc<AtomicUsize>,
}

/// The pump's end of a [`MediaQueue`].
pub(super) struct Queued {
    rx: Receiver<Entry>,
    waiting: Arc<AtomicUsize>,
}

/// What became of an offered media frame.
pub(super) enum Offer {
    Queued,
    /// The depth is reached: the frame is dropped, and the caller counts it.
    Full,
    /// The pump is gone.
    Closed,
}

impl MediaQueue {
    pub(super) fn new() -> (Self, Queued) {
        let (tx, rx) = channel();
        let waiting = Arc::new(AtomicUsize::new(0));
        (Self { tx, waiting: Arc::clone(&waiting) }, Queued { rx, waiting })
    }

    /// Queue a media frame unless the depth is reached. Two producers at the limit can each pass the check, so
    /// the depth is exceeded by at most the number of producers; it bounds staleness, not memory to the byte.
    pub(super) fn offer(&self, frame: MediaFrame) -> Offer {
        if self.waiting.load(Ordering::Relaxed) >= MEDIA_QUEUE_DEPTH {
            return Offer::Full;
        }
        self.waiting.fetch_add(1, Ordering::Relaxed);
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
            self.waiting.fetch_sub(1, Ordering::Relaxed);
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
    // again), or media no longer bounded. At the depth a media frame is refused, what the bridge is owed still
    // queues, and draining makes room for media again.
    #[test]
    fn media_is_bounded_and_what_the_bridge_is_owed_is_not() {
        let (queue, queued) = MediaQueue::new();
        (0..MEDIA_QUEUE_DEPTH).for_each(|_| assert!(matches!(queue.offer(frame(MediaKind::AudioPcm)), Offer::Queued)));
        assert!(matches!(queue.offer(frame(MediaKind::AudioPcm)), Offer::Full));
        assert!(queue.owe(frame(MediaKind::VideoBlockRelease)));

        assert!(queued.recv().is_some());
        assert!(matches!(queue.offer(frame(MediaKind::AudioPcm)), Offer::Queued));
        assert_eq!(queued.drain().len(), MEDIA_QUEUE_DEPTH + 1, "every queued frame is still there, the release among them");

        drop(queued);
        assert!(matches!(queue.offer(frame(MediaKind::AudioPcm)), Offer::Closed));
        assert!(!queue.owe(frame(MediaKind::VideoBlockRelease)));
    }
}
