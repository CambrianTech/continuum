//! A started component's handles: `Running` owns its life (dropping it stops the part), `Teller`
//! hands it acts from anywhere without owning anything.

use super::delivered::Delivered;
use super::Component;
use continuum_flow::{Outbox, StageInput, StageWorker};

/// Tells a running part acts; holds no lifetime.
pub struct Teller<P: Component> {
    input: StageInput<Delivered<P::Input>>,
}

impl<P: Component> Clone for Teller<P> {
    fn clone(&self) -> Self {
        Self { input: self.input.clone() }
    }
}

impl<P: Component> Teller<P> {
    /// Submit once from a synchronous owner. Keep the original act on
    /// backpressure, including any leases and reply channels it carries.
    pub fn try_tell(&self, input: P::Input) -> Result<(), continuum_flow::PushError<P::Input>> {
        use continuum_flow::PushError;
        let act = |delivery: Delivered<P::Input>| match delivery.what {
            super::delivered::What::Input(input) => input,
            super::delivered::What::Rest => unreachable!("only an act was submitted"),
        };
        match self.input.push(Delivered::act(input)) {
            Ok(_) => Ok(()),
            Err(PushError::Full(d)) => Err(PushError::Full(act(d))),
            Err(PushError::Stopped(d)) => Err(PushError::Stopped(act(d))),
        }
    }

    /// A sayer of its own for a thread that must never wait.
    pub fn sayer(&self) -> Sayer<P> {
        Sayer { out: Outbox::new(self.input.clone()) }
    }

    /// Hand the part an act; false once it has stopped.
    pub async fn tell(&self, input: P::Input) -> bool {
        self.input.send(Delivered::act(input)).await.is_ok()
    }

    /// Ask it to rest (its owner rests, or its memory is wanted elsewhere): it gives back what it
    /// holds, and its next input wakes it. False once it has stopped.
    pub async fn rest(&self) -> bool {
        self.input.send(Delivered::rest()).await.is_ok()
    }
}

/// Says acts to a part from a thread that must never stop for it (the engine's step loop): what the part has no room
/// for yet waits here in order, and who takes it, or when, is nothing to the sayer.
pub struct Sayer<P: Component> {
    out: Outbox<Delivered<P::Input>>,
}

impl<P: Component> Sayer<P> {
    /// Say it and go on.
    pub fn say(&mut self, input: P::Input) {
        self.out.flush();
        self.out.send(Delivered::act(input));
    }

    /// Say it unless something said before still waits: for news the next telling covers.
    pub fn say_if_heard(&mut self, input: P::Input) {
        self.out.flush();
        if self.out.waiting() == 0 {
            self.out.send(Delivered::act(input));
        }
    }

    /// Hand over what still waits, as far as the part has room.
    pub fn flush(&mut self) {
        self.out.flush();
    }
}

/// A running part. Its owner tells it acts; dropping it stops the part.
pub struct Running<P: Component> {
    teller: Teller<P>,
    worker: StageWorker<Delivered<P::Input>>,
    windows: super::wiring::Windows,
}

impl<P: Component> Running<P> {
    pub(super) fn new(input: StageInput<Delivered<P::Input>>, worker: StageWorker<Delivered<P::Input>>, windows: super::wiring::Windows) -> Self {
        Self { teller: Teller { input }, worker, windows }
    }

    /// Its window on `topic`, taken by the one owner that reserves room in it before producers send:
    /// a producer that must not lose a record grows the window first, synchronously. Taken once: the
    /// taker becomes the window's only sizer (the component's own `Ctx::resize` no longer reaches it),
    /// and a second take finds nothing. None when it hears no such topic, or it was taken.
    pub fn take_window(&self, topic: continuum_flow::dataflow::TopicName) -> Option<std::sync::Arc<dyn continuum_flow::dataflow::Resize>> {
        self.windows.lock().remove(&topic)
    }

    /// Hand the part an act; false once it has stopped.
    pub async fn tell(&self, input: P::Input) -> bool {
        self.teller.tell(input).await
    }

    /// Ask it to rest; false once it has stopped.
    pub async fn rest(&self) -> bool {
        self.teller.rest().await
    }

    /// A handle to tell it acts from elsewhere, without owning its lifetime.
    pub fn teller(&self) -> Teller<P> {
        self.teller.clone()
    }
}

impl<P: Component> Drop for Running<P> {
    fn drop(&mut self) {
        self.worker.stop();
    }
}
