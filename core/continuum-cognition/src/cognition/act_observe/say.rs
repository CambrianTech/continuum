//! Say a value on a running mind's bus from outside her parts (her deliberation, in cognition): one emitter per
//! (mind, topic), claimed once per bus. A new owner of her after a restart is a new bus, so a new claim.

use std::any::Any;
use std::collections::HashMap;
use std::sync::{Arc, OnceLock, Weak};

use continuum_flow::dataflow::{Emitter, OwnerId, TopicName};
use continuum_sage::component::Bus;

struct Sayer {
    bus: Weak<Bus>,
    /// An `Emitter<T>` for the topic's one value type.
    emitter: Box<dyn Any + Send>,
}

fn sayers() -> &'static parking_lot::Mutex<HashMap<(OwnerId, TopicName), Sayer>> {
    static SAYERS: OnceLock<parking_lot::Mutex<HashMap<(OwnerId, TopicName), Sayer>>> = OnceLock::new();
    SAYERS.get_or_init(parking_lot::Mutex::default)
}

/// Say `value` on `topic` of `persona`'s bus. She says nothing while no owner of her runs here (an eval mind with no
/// senses), and the probe names a topic another writer holds.
pub fn say<T: Send + Sync + 'static>(persona: uuid::Uuid, topic: TopicName, value: T) {
    let id = OwnerId(persona);
    let Some(bus) = continuum_sage::mind::bus_of(id) else { return };
    let mut sayers = sayers().lock();
    let key = (id, topic);
    let current = sayers.get(&key).is_some_and(|sayer| sayer.bus.upgrade().is_some_and(|held| Arc::ptr_eq(&held, &bus)));
    if !current {
        match bus.emitter::<T>(topic) {
            Ok(emitter) => {
                sayers.insert(key, Sayer { bus: Arc::downgrade(&bus), emitter: Box::new(emitter) });
            }
            Err(taken) => {
                continuum_base::probe!(class = "mind.said.refused", persona = %persona, topic = taken.0 .0, "another writer holds this topic on her bus: not said");
                return;
            }
        }
    }
    if let Some(emitter) = sayers.get_mut(&key).and_then(|sayer| sayer.emitter.downcast_mut::<Emitter<T>>()) {
        emitter.emit(value);
    }
}
