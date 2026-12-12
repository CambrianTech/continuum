//! Each mind's captured calls in a window, read through the capture's own playback (`continuum_capture::prompt_capture`):
//! the exact request she was served and the terms it was dispatched under. A call captured before its terms were
//! recorded is counted and left out, never sent under guessed terms.

use std::collections::BTreeMap;
use std::num::NonZeroUsize;

use continuum_capture::capture::prompt_class_offline;
use continuum_capture::prompt_capture::Playback;
use continuum_engine::ai::think::DispatchTerms;
use continuum_engine::ai::types::TextGenerationResponse;
use continuum_engine::ai::TextGenerationRequest;
use continuum_engine::ai::inference_error::InferenceError;
use continuum_vitals::account::Window;
use uuid::Uuid;

/// Why the window's calls could not be read.
#[derive(Debug, thiserror::Error)]
pub enum CallsRefused {
    #[error("the captures at {0} could not be listed: {1}")]
    Unlisted(std::path::PathBuf, std::io::Error),
    #[error("mind {0}'s captures did not read: {1}")]
    Unread(Uuid, String),
    #[error("no call in the window had its dispatch terms recorded ({unrecorded} were captured before they were)")]
    Nothing { unrecorded: usize },
}

/// One call to send again.
pub struct Call {
    pub started_at_ms: u64,
    pub request: TextGenerationRequest,
    pub terms: DispatchTerms,
}

/// The window's calls, by mind, each mind's in the order she sent them.
pub struct Calls {
    minds: BTreeMap<Uuid, Vec<Call>>,
}

impl Calls {
    pub fn calls(&self) -> usize {
        self.minds.values().map(Vec::len).sum()
    }

    pub fn minds(&self) -> usize {
        self.minds.len()
    }

    pub fn by_mind(self) -> BTreeMap<Uuid, Vec<Call>> {
        self.minds
    }
}

/// Calls read back a page at a time, newest first, until a page starts before the window.
const PAGE: NonZeroUsize = match NonZeroUsize::new(256) {
    Some(page) => page,
    None => NonZeroUsize::MIN,
};

/// The calls of the node whose home `CONTINUUM_HOME` names now, read as boot registers its captures.
pub fn in_window(window: Window) -> Result<Calls, CallsRefused> {
    let class = prompt_class_offline().map_err(|why| CallsRefused::Unlisted(std::path::PathBuf::from("fixtures/prompt-captures"), why))?;
    let scope = class.dir();
    let listed = std::fs::read_dir(&scope).map_err(|why| CallsRefused::Unlisted(scope.clone(), why))?;
    let mut minds = BTreeMap::new();
    let mut unrecorded = 0;
    for entry in listed.flatten() {
        let Ok(mind) = entry.file_name().to_string_lossy().parse::<Uuid>() else { continue }; // a file, not a mind's directory
        let playback = Playback::of(&class, mind);
        let unread = |why: String| CallsRefused::Unread(mind, why);
        let mut cursors = Vec::new();
        let mut position: Option<String> = None;
        loop {
            let page = playback.page(position.as_deref(), false, PAGE).map_err(|why| unread(why.to_string()))?;
            let reached_start = page.entries.first().is_none_or(|first| first.started_at_ms < window.from);
            cursors.extend(page.entries.iter().filter(|call| window.contains(call.started_at_ms)).map(|call| (call.started_at_ms, call.cursor.clone())));
            match page.older {
                Some(older) if !reached_start => position = Some(older),
                _ => break,
            }
        }
        cursors.sort();
        let mut hers = Vec::with_capacity(cursors.len());
        for (started_at_ms, cursor) in cursors {
            let call = playback.call(&cursor).map_err(|why| unread(why.to_string()))?;
            match call.head.terms {
                Some(terms) => hers.push(Call { started_at_ms, request: call.request, terms: terms.terms() }),
                None => unrecorded += 1,
            }
        }
        if !hers.is_empty() {
            minds.insert(mind, hers);
        }
    }
    if minds.is_empty() {
        return Err(CallsRefused::Nothing { unrecorded });
    }
    if unrecorded > 0 {
        eprintln!("window-replay: {unrecorded} calls in the window were captured before their terms were recorded: left out");
    }
    Ok(Calls { minds })
}

/// How a mind's replayed calls ended.
#[derive(Default)]
pub struct Ended {
    answered: usize,
    refused: BTreeMap<String, usize>,
}

impl Ended {
    pub fn count(&mut self, ended: Result<TextGenerationResponse, InferenceError>) {
        match ended {
            Ok(_) => self.answered += 1,
            Err(refusal) => *self.refused.entry(refusal.to_string()).or_default() += 1,
        }
    }
}

impl std::fmt::Display for Ended {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "answered {}", self.answered)?;
        for (why, count) in &self.refused {
            write!(f, ", refused {count}: {why}")?;
        }
        Ok(())
    }
}
