//! Every subscribed track owns its forwarder. Audio and video use the same
//! queue for opening, streaming and closing, even on cancellation.
use continuum_bridge_protocol::{BridgeEvent, MediaKind};
use std::{collections::HashMap, future::Future, hash::Hash, io};
use tokio::sync::mpsc;
pub(crate) enum Outbound {
    Control(Vec<u8>),
    Payload(MediaKind, u16, Vec<u8>),
}
impl Outbound {
    pub(crate) fn control(event: BridgeEvent) -> io::Result<Self> {
        let json = serde_json::to_vec(&event)?;
        Ok(Self::Control(continuum_bridge_protocol::encode_frame(
            &json, None,
        )))
    }
    pub fn encode_into(self, buf: &mut Vec<u8>) {
        match self {
            Self::Control(bytes) => *buf = bytes,
            Self::Payload(kind, channel, bytes) => {
                continuum_bridge_protocol::encode_media_frame_into(buf, kind, channel, &bytes)
            }
        }
    }
}
pub(crate) struct Channel {
    id: u16,
    queue: mpsc::UnboundedSender<Outbound>,
    opened: std::cell::Cell<bool>,
}
impl Channel {
    pub(crate) fn new(id: u16, queue: mpsc::UnboundedSender<Outbound>) -> Self {
        Self {
            id,
            queue,
            opened: std::cell::Cell::new(false),
        }
    }
    /// The id its frames and its close are sent under.
    pub(crate) fn id(&self) -> u16 {
        self.id
    }
    pub(crate) fn send(&self, item: Outbound) -> io::Result<()> {
        self.queue
            .send(item)
            .map_err(|_| io::Error::from(io::ErrorKind::BrokenPipe))?;
        self.opened.set(true);
        Ok(())
    }
}
impl Drop for Channel {
    fn drop(&mut self) {
        if self.opened.get() {
            if let Ok(close) =
                Outbound::control(BridgeEvent::MediaChannelClosed { channel: self.id })
            {
                let _ = self.queue.send(close);
            }
        }
    }
}

struct Forwarder(tokio::task::JoinHandle<()>);
impl Drop for Forwarder {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// One forwarder per track, by the track's id. Starting a track that has one ends the one it had.
pub(crate) struct Subscriptions<K>(HashMap<K, Forwarder>);
impl<K> Default for Subscriptions<K> {
    fn default() -> Self {
        Self(HashMap::new())
    }
}
impl<K: Eq + Hash> Subscriptions<K> {
    pub(crate) fn start(&mut self, track: K, task: impl Future<Output = ()> + Send + 'static) {
        self.0.insert(track, Forwarder(tokio::spawn(task)));
    }
    pub(crate) fn stop(&mut self, track: &K) {
        self.0.remove(track);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn unsubscribing_ends_even_a_silent_track_and_room_exit_ends_the_rest() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut tracks = Subscriptions::default();
        for id in [1, 2] {
            let queue = tx.clone();
            let channel = Channel::new(id, queue);
            tracks.start(id, async move {
                channel
                    .send(Outbound::Payload(MediaKind::AudioPcm, id, vec![0, 0]))
                    .unwrap();
                std::future::pending::<()>().await;
                drop(channel);
            });
        }
        for _ in 0..2 {
            assert!(matches!(rx.recv().await, Some(Outbound::Payload(..))));
        }
        let mut closed = async |id| {
            let Some(Outbound::Control(bytes)) = rx.recv().await else {
                panic!("missing close")
            };
            assert!(
                matches!(serde_json::from_slice(&bytes[4..]).unwrap(),BridgeEvent::MediaChannelClosed{channel} if channel==id)
            );
        };
        tracks.stop(&1);
        closed(1).await;
        drop(tracks);
        closed(2).await;
    }

    // what this catches: a track started again while it has a forwarder (a camera back from a mute, a
    // resubscribe after a full reconnect) keeping both, so the old one holds its block and its channel for the
    // life of the room and the core never hears that channel close.
    #[tokio::test]
    async fn a_track_started_again_ends_the_forwarder_it_had() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut tracks = Subscriptions::default();
        let forwarder = |id: u16| {
            let queue = tx.clone();
            let channel = Channel::new(id, queue);
            async move {
                channel
                    .send(Outbound::Payload(MediaKind::VideoBlock, id, vec![0]))
                    .unwrap();
                std::future::pending::<()>().await;
                drop(channel);
            }
        };
        tracks.start("camera", forwarder(1));
        assert!(matches!(rx.recv().await, Some(Outbound::Payload(_, 1, _))));
        tracks.start("camera", forwarder(2));
        // The first one's close and the second one's first frame: two tasks on one queue, either order.
        let (mut first_closed, mut second_sent) = (false, false);
        for _ in 0..2 {
            match rx.recv().await {
                Some(Outbound::Control(bytes)) => {
                    assert!(matches!(
                        serde_json::from_slice(&bytes[4..]).unwrap(),
                        BridgeEvent::MediaChannelClosed { channel: 1 }
                    ));
                    first_closed = true;
                }
                Some(Outbound::Payload(_, 2, _)) => second_sent = true,
                _ => panic!("neither the first forwarder's close nor the second one's frame"),
            }
        }
        assert!(first_closed && second_sent);
        assert_eq!(tracks.0.len(), 1, "one forwarder for the track");
        drop(tracks);
        let Some(Outbound::Control(bytes)) = rx.recv().await else {
            panic!("the forwarder left did not close")
        };
        assert!(matches!(
            serde_json::from_slice(&bytes[4..]).unwrap(),
            BridgeEvent::MediaChannelClosed { channel: 2 }
        ));
    }
}
