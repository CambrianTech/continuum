//! One connection's queue onto the bridge's socket, drained by its one pump.
//!
//! Two kinds of entry, in arrival order:
//! - video, latest-wins per channel: at most one frame waits for a channel, and a newer one replaces it, so
//!   waiting video is bounded to one frame a channel whatever the bridge does;
//! - what the bridge is OWED (a mind's voice, a frame's release, a block's answer): never refused and never shed. A
//!   dropped release is a slot the bridge can never write again, and a dropped sentence is a reply with a hole in it.
//!   Voice is bounded at its source: the reply speaker sends one sentence ahead of the one being heard.

use super::MediaFrame;
use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;

enum Item {
    /// The frame waiting for this channel in the latest table, if a newer one has not been taken already.
    Latest(u16),
    Owed(MediaFrame),
    /// The connection ended: the pump stops.
    End,
}

/// The one waiting video frame of each channel.
type Newest = Arc<Mutex<HashMap<u16, MediaFrame>>>;

pub(super) struct MediaQueue {
    tx: Sender<Item>,
    latest: Newest,
}

/// The pump's end of a [`MediaQueue`].
pub(super) struct Queued {
    rx: Receiver<Item>,
    latest: Newest,
}

/// What became of an offered media frame.
pub(super) enum Offer {
    Queued,
    /// The older frame of its channel that it replaced was dropped, and the caller counts it.
    Dropped,
    /// The connection ended.
    Closed,
}

impl MediaQueue {
    pub(super) fn new() -> (Self, Queued) {
        let (tx, rx) = channel();
        let latest = Newest::default();
        (Self { tx, latest: Arc::clone(&latest) }, Queued { rx, latest })
    }

    fn send(&self, item: Item) -> Offer {
        match self.tx.send(item) {
            Ok(()) => Offer::Queued,
            Err(_) => Offer::Closed,
        }
    }

    /// Queue `channel`'s newest video frame in place of the one still waiting for it, if any.
    pub(super) fn offer_latest(&self, channel: u16, frame: MediaFrame) -> Offer {
        let replaced = self.latest.lock().insert(channel, frame).is_some();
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
    pub(super) fn recv(&self) -> Option<MediaFrame> {
        loop {
            let frame = match self.rx.recv().ok()? {
                Item::End => return None,
                Item::Owed(frame) => Some(frame),
                Item::Latest(channel) => self.latest.lock().remove(&channel),
            };
            if frame.is_some() {
                return frame;
            }
        }
    }

    /// Every frame queued so far, without waiting.
    #[cfg(test)]
    pub(super) fn drain(&self) -> Vec<MediaFrame> {
        self.rx
            .try_iter()
            .filter_map(|item| match item {
                Item::Owed(frame) => Some(frame),
                Item::Latest(channel) => self.latest.lock().remove(&channel),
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

    // what this catches: a sentence or a release lost, or out of its order, behind media that waits; and anything taken or
    // queued after the connection ended.
    #[test]
    fn what_the_bridge_is_owed_is_written_in_order_and_never_shed() {
        let (queue, queued) = MediaQueue::new();
        assert!(queue.owe(frame(MediaKind::AudioPcm, 1)));
        assert!(matches!(queue.offer_latest(1, frame(MediaKind::VideoRgba, 2)), Offer::Queued));
        assert!(queue.owe(frame(MediaKind::AudioPcm, 3)));
        assert!(queue.owe(frame(MediaKind::VideoBlockRelease, 4)));
        let written: Vec<u8> = (0..4).filter_map(|_| queued.recv()).flat_map(|frame| frame.payload).collect();
        assert_eq!(written, [1, 2, 3, 4]);

        queue.owe(frame(MediaKind::AudioPcm, 5));
        queue.close();
        assert!(queued.recv().is_some(), "queued before the end: written");
        assert!(queued.recv().is_none(), "the connection ended");
        drop(queued);
        assert!(!queue.owe(frame(MediaKind::VideoBlockRelease, 6)));
    }

    // what this catches: video piling up behind a stalled bridge (a second of RGBA is hundreds of megabytes).
    // A channel has at most one waiting frame: a newer one replaces it, counted as a drop, and the pump writes
    // the newest once; another channel's frame is its own.
    #[test]
    fn a_channel_has_one_waiting_video_frame_and_it_is_the_newest() {
        let (queue, queued) = MediaQueue::new();
        assert!(matches!(queue.offer_latest(1, frame(MediaKind::VideoRgba, 1)), Offer::Queued));
        assert!(matches!(queue.offer_latest(1, frame(MediaKind::VideoRgba, 2)), Offer::Dropped));
        assert!(matches!(queue.offer_latest(2, frame(MediaKind::VideoRgba, 3)), Offer::Queued));
        let written: Vec<Vec<u8>> = queued.drain().into_iter().map(|frame| frame.payload).collect();
        assert_eq!(written, [vec![2], vec![3]]);
    }
}
