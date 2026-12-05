//! Persona's half of the scripted conversation fixture
//! (`cognition::conversation::scripted_conversation`): the airc citizen a test hands the loop,
//! read back through persona's [`CitizenConversation`].

use std::sync::Arc;

use crate::cognition::conversation::scripted_conversation::ScriptedConversation;
use crate::persona::airc_citizen::AircCitizen;
use crate::persona::service_loop::CitizenConversation;

impl CitizenConversation for ScriptedConversation {
    fn stream_citizen(&self) -> Option<Arc<dyn AircCitizen>> {
        self.attachment::<Arc<dyn AircCitizen>>()
    }
}
