//! One committed call of hers, dispatched through her connection: the work a `CommandCall` runs on her hands
//! (MIND-PARTS §8b), and what a mind with no hands of her own (a harness, an eval) awaits directly. The refusals a call
//! can meet before or at dispatch are typed here, once.

use std::borrow::Cow;

use continuum_client::{ClientError, Connection};
use crate::runtime::InProcessTransport;
use serde_json::Value;

use super::command_executor::{is_reported_sentinel, manual_blanks_in};

/// Why a call in her batch did not run: its generation held it, its arguments were refused typed before dispatch, or
/// the substrate refused the dispatch itself.
#[derive(Debug)]
pub enum Refused {
    /// The classifier held it: its generation never committed it (cut, errored, unreported, or
    /// malformed). Never dispatched.
    Held(crate::ai::types::CallEnding),
    Arguments { canonical: String, refusal: crate::sdk_codegen::ArgumentsRefusal },
    Client(ClientError),
    /// Its run panicked on her hands; contained there, and nothing else of hers stopped.
    Panicked { verb: String },
    /// The same act was already running as call `to` (MIND-PARTS §8b): nothing ran twice, and its result goes to the
    /// act that started it.
    Joined { to: u64 },
    /// Her hands said this call ended, and its result had already moved to another asker: a defect, said as one.
    Taken { verb: String },
}

/// What a dispatched call returned, and the command a wrapped call redirected to, so its own projector reads it.
pub type Dispatched = (Value, Option<&'static str>);

/// Run `call` through `conn` (her connection, scoped to the room it acts in).
pub(crate) async fn dispatch(conn: Connection<InProcessTransport>, call: crate::ai::types::ToolCall, persona_name: String) -> Result<Dispatched, Refused> {
    // Tool name IS the command name. Map the underscore form some
    // models emit (`code_read`) back to the slash form (`code/read`)
    // — but only ALLOCATE when there's actually an underscore; the
    // slash-native common case borrows (no memcopy).
    let command: Cow<str> = if call.name.contains('_') {
        Cow::Owned(call.name.replace('_', "/"))
    } else {
        Cow::Borrowed(call.name.as_str())
    };
    // Value-native dispatch: the input is already a Value, so go
    // through execute_value — no to_value/from_value round-trip. The
    // one clone is the genuine borrowed→owned boundary copy (we must
    // own it to stamp the scope). No per-call timing guard here: it
    // would allocate on every call (TimingGuard is not a no-op when
    // logging is off), and dispatch latency is already captured by the
    // executor's command_completed event + measured by the load harness.
    // THE MANUAL'S BLANK IS NOT A VALUE — refused here, once, for every verb.
    // The manual says "emit this SHAPE; every `<replace-with-…>` is a blank you
    // fill in" and small tiers copy the block: `code/edit <replace-with-string>`
    // (Kimi, 5090, 2026-09-16), `work/release({"card_id":"<string>"})` ×12 in
    // a turn (09-14), sixty-four-zero artifact hashes on work/submit ×56 in a
    // day (M5, 09-16). Each verb refused in its own words and she tried again.
    // One seam names the FIELD and what belongs in it, and never dispatches.
    let canonical = crate::ai::tool_dialect::resolve_wire_name(&call.name);
    let accepted = match super::arguments::accept_before_dispatch(&canonical, &call.input) {
        Ok(accepted) => accepted,
        Err(refusal) => {
            continuum_base::probe!(
                class = "tool.call.arguments_refused",
                persona = %persona_name,
                command = %canonical,
                refusal = %refusal,
                "a tool call's arguments did not decode as its command's params — refused before it ran"
            );
            return Err(Refused::Arguments { canonical, refusal });
        }
    };
    // Ok carries the command a wrapped call redirected to, so its own projector reads it.
    let outcome: Result<Dispatched, Refused> = match manual_blanks_in(&call.input) {
        // A reported note is answered here, before the router: never a command path to
        // permission-check or resolve, and her teacher text is the whole result.
        _ if is_reported_sentinel(&call.name) => Err(Refused::Client(ClientError::Refused {
            command: call.name.clone(),
            outcome: None,
            reason: format!("reported, not run: {}", call.input),
            refusal: None,
        })),
        blanks if !blanks.is_empty() => {
            continuum_base::probe!(
                class = "tool.call.manual_blank",
                persona = %persona_name,
                command = %command,
                fields = %blanks.join(","),
                "a tool call carried the manual's placeholder as a value — refused before dispatch"
            );
            Err(Refused::Client(ClientError::Refused {
                command: command.to_string(),
                outcome: None,
                refusal: None,
                reason: format!(
                    "you sent the manual's blank as a value for {}: the example block is a \
                     SHAPE, and `<replace-with-…>` / a run of zeros marks a field YOU fill \
                     from your own work (a real path, a real id from the board, the sha256 of \
                     your patch). Nothing was run. Put the real value there — or omit the \
                     field where the verb says it derives it — and call again.",
                    blanks
                        .iter()
                        .map(|f| format!("`{f}`"))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            }))
        }
        _ => {
            conn.commands()
                .execute_value(accepted.redirect.unwrap_or(command.as_ref()), accepted.input.into_owned()) // unwrap_or: no redirect = the call runs as she named it
                .await
                .map(|value| (value, accepted.redirect))
                .map_err(Refused::Client)
        }
    };
    outcome
}

/// Each call of `batch` and its end, in the batch's order: a held call answers with why it never ran; every committed
/// call runs on her hands, or, for a mind with none here, through the same dispatch awaited directly.
pub(crate) async fn dispatch_committed(
    batch: &crate::ai::types::CallBatch,
    conn: &Connection<InProcessTransport>,
    ctx: &super::ToolExecutionContext,
) -> Result<Vec<(String, Result<Dispatched, Refused>)>, super::ToolError> {
    use crate::ai::types::Disposed;
    let committed: Vec<crate::ai::types::ToolCall> = batch
        .entries()
        .iter()
        .filter_map(|entry| match entry {
            Disposed::Committed(committed) => Some(committed.call().clone()),
            Disposed::Held(_) => None,
        })
        .collect();
    let mut ran = match crate::cognition::mind_parts::hands_of(ctx.persona_id) {
        Some(hands) => {
            let asked = committed
                .into_iter()
                .map(|call| {
                    let act = crate::cognition::act_observe::act_fingerprint(std::iter::once(&call));
                    (call, continuum_sage::call::ActKey(act.bytes()))
                })
                .collect();
            hands.run_all(conn, &ctx.persona_name, asked).await.map_err(|_stopped| super::ToolError::ExecutionFailed {
                tool: "batch".to_string(),
                underlying: "her hands stopped while her calls were outstanding; what they did is unknown".to_string(),
            })?
        }
        None => futures::future::join_all(committed.into_iter().map(|call| dispatch(conn.clone(), call, ctx.persona_name.clone()))).await,
    }
    .into_iter();
    let mut ends = Vec::with_capacity(batch.len());
    for entry in batch.entries() {
        let id = entry.call().id.clone();
        let end = match entry {
            Disposed::Held(held) => Err(Refused::Held(held.ending())),
            Disposed::Committed(_) => match ran.next() {
                Some(end) => end,
                None => Err(Refused::Taken { verb: crate::ai::tool_dialect::resolve_wire_name(&entry.call().name) }),
            },
        };
        ends.push((id, end));
    }
    Ok(ends)
}
