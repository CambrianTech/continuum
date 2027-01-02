//! The served template's declaration of a set of tools, for the verbs a mind gains after her prompt began: asked
//! of the template once per model and tool set (`llama::ChatTemplates::declares`), then read from here.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock};

use continuum_types::ai::types::NativeToolSpec;
use parking_lot::Mutex;

use crate::inference::backends::llamacpp::LlamaCppBackend;

/// A model and the tool set asked of its template, as the request carries them.
#[derive(PartialEq, Eq, Hash)]
struct Asked {
    model: String,
    tools: String,
}

static DECLARED: LazyLock<Mutex<HashMap<Asked, Option<Arc<str>>>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// What `backend`'s template writes to declare `tools`; `None` when it gives no one clean answer or refuses the
/// render. The answer is kept, a refusal included, so a template that cannot say is asked once.
pub(super) fn by_template(backend: &LlamaCppBackend, tools: &[NativeToolSpec]) -> Option<Arc<str>> {
    if tools.is_empty() {
        return None;
    }
    let asked = Asked { model: backend.model_id().to_owned(), tools: serde_json::Value::Array(crate::inference::request_body::openai_tools(tools)).to_string() }; // cold: once per act that carries tail verbs, a few hundred bytes
    let mut declared = DECLARED.lock();
    if let Some(known) = declared.get(&asked) {
        return known.clone(); // cold: an Arc's count
    }
    let registry_template = || crate::model_registry::try_global().and_then(|reg| reg.model(backend.model_id())).and_then(|m| m.chat_template.as_deref().map(str::to_owned)); // cold: only at the templates' one-time init
    let said = match backend.declares_tools(&asked.tools, registry_template) {
        Ok(said) => said.map(Arc::<str>::from),
        // A template that refuses this stub render refuses her turn's render too, where the turn fails and says why
        // (`render_chat_turn`): here it is only "no declaration". Whether her tail verbs are called is `inference.generate.exit`'s `settled_tail`.
        Err(_refused) => None,
    };
    let kept = declared.entry(asked).or_insert(said);
    kept.clone() // cold: an Arc's count, once per model and tool set
}
