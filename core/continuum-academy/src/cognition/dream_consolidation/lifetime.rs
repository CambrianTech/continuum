//! How long a mind's own work may run: while she is hosted here. The host of her slot owns a
//! [`Hosting`] and ends it when she departs or another slot replaces hers; work done for her holds
//! the [`Stay`] it hands out. An activity switch, a swap of her memory or an engine reload is not a
//! departure, so none of them ends it.

use tokio::sync::watch;
use uuid::Uuid;

/// One hosting of a mind, held by whoever hosts her. Ended by [`Hosting::end`] or by its drop.
pub struct Hosting {
    ended: watch::Sender<bool>,
    id: Uuid,
}

impl Hosting {
    pub fn begin() -> Self {
        Self { ended: watch::Sender::new(false), id: Uuid::now_v7() }
    }

    /// Her stay under this hosting, for work that ends with it.
    pub fn stay(&self) -> Stay {
        Stay { ended: self.ended.subscribe(), id: self.id }
    }

    /// She departed, or another hosting replaced this one.
    pub fn end(&self) {
        self.ended.send_replace(true);
    }
}

/// A mind's stay under one [`Hosting`]. A rehosted mind has another stay, with another id.
#[derive(Clone)]
pub struct Stay {
    ended: watch::Receiver<bool>,
    id: Uuid,
}

impl Stay {
    pub fn id(&self) -> Uuid {
        self.id
    }

    /// Ready once this stay is over; at once when it already is.
    pub async fn over(&mut self) {
        // Its host said so, or its host is gone (the wait's error): over either way.
        let ended = self.ended.wait_for(|ended| *ended).await;
        drop(ended);
    }
}

/// Who is hosted here now: her stay, or `None` when she is not hosted.
pub trait HostedStays: Send + Sync {
    fn stay(&self, persona: Uuid) -> Option<Stay>;
}
