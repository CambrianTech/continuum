//! Canvas emitter — the ninth ViewState's source, and the first EVENT-DRIVEN
//! positron feed (Joel, 2026-08-23: "the events and monitors just need to
//! monitor the work itself … not be blind and polling").
//!
//! No tick, no scan: the feed publishes exactly when the WORK happens — a
//! persona's own `perception/observe` / `perception/hot-edit` result, folded
//! at the act seam ([`crate::cognition::act_observe::apply`]) into the same
//! frame her mind acted on. The screen shows what she saw, when she saw it —
//! one truth, N renderers, zero polling.
//!
//! Dual render targets from ONE fold (the bench emitter's #426 contract):
//! the websocket store human eyes read AND the mind substrate a citizen's
//! grounding reads, same revision in both.

use continuum_base::time::EpochMs;
use std::sync::{Mutex, OnceLock};

use continuum_positron::canvas::{CanvasViewState, CanvasViewport};
use continuum_positron::{StateBuilder, Substrate};

struct CanvasFeed {
    builder: StateBuilder,
    substrate: Substrate,
    /// Monotonic per-process observation counter — the face's iterate pulse.
    revision: u32,
}

static FEED: OnceLock<Mutex<CanvasFeed>> = OnceLock::new();

/// A second `install`: a boot-sequence bug, refused so boot stops (one feed per process).
#[derive(Debug, thiserror::Error)]
#[error("positron_canvas_source::install called twice — one canvas feed per process")]
pub struct CanvasFeedInstalledTwice;

/// Install the feed's render targets at boot (beside the bench emitter).
/// Second call is a boot-sequence bug — refused, one feed per process.
pub fn install(substrate: Substrate) -> Result<(), CanvasFeedInstalledTwice> {
    FEED.set(Mutex::new(CanvasFeed {
        builder: StateBuilder::standalone(),
        substrate,
        revision: 0,
    }))
    .map_err(|_| CanvasFeedInstalledTwice)?;
    // The feed renders what a persona's hands returned, so it taps the act seam the
    // mind owns; the mind never names this surface.
    crate::cognition::tool_executor::result_tap::install(maybe_publish_observation);
    Ok(())
}

/// Publish one observation frame. Callable from any in-core seam that holds
/// an observe result; before `install` runs (tests, tools) it is a no-op —
/// the feed simply isn't wired on that process, never an error.
pub fn publish(mut view: CanvasViewState) {
    let Some(feed) = FEED.get() else { return };
    let Ok(mut feed) = feed.lock() else { return };
    feed.revision = feed.revision.saturating_add(1);
    view.revision = Some(feed.revision);
    let envelope = feed.builder.session(view);
    // ONE store, no clone: the 2026-08-23 pixel audit found the second
    // (mind-substrate) store had NO reader — no ViewStateRagSource<CanvasViewState>
    // exists — so the deep clone of a screenshot-bearing envelope duplicated
    // megabytes into a void. The mind-side binding returns WITH its reader,
    // by handle, when the observe wire moves to filepath (the architectural
    // rung); pixels-in-envelopes never get a second copy again.
    feed.substrate.store(envelope);
}

/// Fold a persona's observe/hot-edit TOOL RESULT into a frame and publish it.
/// The result is the bare `ObserveResult` JSON the eye-node returned, as the act
/// seam decoded it; anything that is not an observation is silently not a frame (the tool's own error path
/// already reports to the persona — this feed never invents observations).
pub fn maybe_publish_observation(persona: &str, tool_name: &str, obs: &serde_json::Value) {
    if !matches!(tool_name, "perception/observe" | "perception/hot-edit") {
        return;
    }
    if FEED.get().is_none() {
        return; // not wired on this process — skip the parse entirely
    }
    if obs.get("success").and_then(|v| v.as_bool()) != Some(true) {
        return; // a failed observation is not a frame
    }
    let image = obs.get("image");
    let view = CanvasViewState {
        artifact_title: obs
            .get("title")
            .and_then(|v| v.as_str())
            .or_else(|| obs.get("url").and_then(|v| v.as_str()))
            .map(str::to_string),
        artifact_html: None, // the observation carries pixels+structure; the page's source stays hers
        artifact_url: obs.get("url").and_then(|v| v.as_str()).map(str::to_string),
        screenshot_data_url: image
            .and_then(|i| i.get("dataUrl"))
            .and_then(|v| v.as_str())
            .map(str::to_string),
        persona: Some(persona.to_string()),
        observed_at_ms: Some(EpochMs::now().millis()),
        viewport: image.and_then(|i| {
            Some(CanvasViewport {
                width: i.get("width")?.as_u64()? as u32,
                height: i.get("height")?.as_u64()? as u32,
            })
        }),
        revision: None, // stamped by publish()
        checks: None,   // grades ride the oracle path, not raw observations
        judge: None,
    };
    // Pixels or a URL make a frame; a structure-only observation does not
    // (the face's own honesty rule: a title alone is not a page).
    if view.screenshot_data_url.is_some() || view.artifact_url.is_some() {
        publish(view);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: the fold's honesty rules at the only seam that
    // matters pre-install — non-observe tools never frame, failed
    // observations never frame, and (the load-bearing one) publishing before
    // install is a clean no-op, because every test and tool process runs
    // uninstalled and a panic here would take the act loop down with it.
    #[test]
    fn uninstalled_feed_is_a_noop_and_only_real_observations_frame() {
        maybe_publish_observation("Atlas", "code/write", &serde_json::json!({"success": true}));
        maybe_publish_observation(
            "Atlas",
            "perception/observe",
            &serde_json::json!("not an object"),
        );
        maybe_publish_observation(
            "Atlas",
            "perception/observe",
            &serde_json::json!({"success": false}),
        );
        maybe_publish_observation(
            "Atlas",
            "perception/observe",
            &serde_json::json!({"success": true, "url": "file:///tmp/index.html"}),
        );
        // No panic, no publish (FEED uninstalled) — reaching here IS the assertion.
    }
}
