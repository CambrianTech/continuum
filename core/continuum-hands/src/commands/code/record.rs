//! `code/record/append`: a mind adds what she did to a run record in her workspace, signed.
//!
//! A run record (`continuum-workspec`) is the proof of a piece of work: one signed entry per line, each naming
//! the one before. This verb is the only way a mind's signature gets onto one. She gives what she did; her node
//! signs it with a key she never sees ([`RecordSigner`]), as her immutable id, after verifying every line
//! already in the file, under the record's own lock. Nothing of the key is in the call, its result or a probe.
//!
//! Who may write is the record's own to say (spec, "Who may write to a record"): the key that signed `opened`
//! keeps the run and vouches every other key, to a seat if it names one. Her entry is judged by that rule
//! before a byte is written, exactly as a reader will judge it.
//!
//! The record must be inside her workspace, whatever else her trust lets her write: a signature is a statement
//! that she did this work here.

pub mod keep;
pub mod key;

use std::sync::Arc;

use continuum_kernel::identity::record_append::{AppendRefusal, Entry, NotHolding, Standing};
use continuum_kernel::identity::record_signer::RecordSigner;
use continuum_kernel::identity::PeerId;
use continuum_workspec::admission::Holding;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::git::workspace_root_for;
use super::github::card_verdict::{BoardsUnread, CardBoards};
use crate::code::path_security::{PathSecurity, PathSecurityError};
use crate::modules::code::CodeState;
use crate::sdk_codegen::{Category, CommandError, NextCall, NextMoves, NoMove, Refusal, RefusalCause, VerbRef};

/// The verb a refusal offers: reading the record shows which run it is. This command is found through help and
/// is not in her standing tools, so a refusal never names it.
const READ: VerbRef<crate::modules::code_commands::CodeRead> = VerbRef::in_hands();

#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema)]
#[ts(export, export_to = "../../../protocol/typescript/code/RecordAppendParams.ts")]
pub struct RecordAppendParams {
    /// The work card you hold for this run (its id from the board). An entry is written for held work: you
    /// must hold a live claim on this card when it is written.
    #[ts(type = "string")]
    pub card: uuid::Uuid,
    /// The run record file, relative to the workspace root (one JSON entry per line).
    pub record: String,
    /// The run this record is, exactly as its first entry names it.
    pub run: String,
    /// What kind of entry this is (`claimed`, `produced`, `submitted`, ...). The record is one its keeper
    /// opened and vouched you into; this never begins one.
    pub kind: String,
    /// The entry's body: the fields this kind carries.
    #[serde(default)]
    #[ts(type = "Record<string, unknown>")]
    pub body: serde_json::Map<String, serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../protocol/typescript/code/RecordAppendResult.ts")]
pub struct RecordAppendResult {
    /// The entry's place in the record, from 0.
    #[ts(type = "number")]
    pub seq: u64,
    /// The entry's id: what the next entry names as `prev`.
    #[ts(type = "string")]
    pub id: continuum_workspec::Id,
    /// The public key that signed it (base64url, unpadded), for a trust file to bind to `by`.
    #[ts(type = "string")]
    pub key: continuum_workspec::Unpadded<{ continuum_workspec::PUBLIC_KEY_LEN }>,
    /// Who the entry says did it: the signer's immutable id.
    pub by: String,
}

/// Why nothing was appended.
#[derive(Debug, thiserror::Error)]
enum NotAppended {
    #[error("a run record is signed only inside the workspace: {0}")]
    Outside(#[from] PathSecurityError),
    #[error(transparent)]
    Refused(AppendRefusal),
}

impl RefusalCause for NotAppended {
    fn category(&self) -> Category {
        match self {
            // not in her workspace, or a run whose keeper has not admitted her to write this
            NotAppended::Outside(_) | NotAppended::Refused(AppendRefusal::NotAdmitted(_) | AppendRefusal::NotHolding(_) | AppendRefusal::HeldElsewhere | AppendRefusal::NotKeeper) => {
                Category::Denied
            }
            NotAppended::Refused(_) => Category::Invalid,
        }
    }
}

/// What the blocking worker could not do: read or make her key, or write her entry.
enum NotSigned {
    Key(continuum_host::private_file::PrivateRefusal),
    Entry(AppendRefusal),
}

/// What she can do about it. A record of another run is hers to name correctly. One that does not hold was
/// signed by its writers and no call of hers repairs it; one she is not admitted to waits on its keeper's vouch.
fn refused(cause: NotAppended, record: String) -> CommandError {
    let next = match &cause {
        // the refusal's own words name the run the record is; her next step is to look at the record
        NotAppended::Refused(AppendRefusal::OtherRun { .. }) => {
            let first = crate::modules::code_commands::CodeReadParams { file_path: record, start_line: Some(1), end_line: Some(1) };
            match NextCall::new(READ, &first, "the record's first entry names the run it is: check this entry belongs there") {
                Ok(call) => NextMoves::call(call),
                Err(unwritable) => return CommandError::Internal(unwritable.to_string()), // cold: a refusal being written
            }
        }
        _ => NextMoves::None(NoMove::AwaitsAnother),
    };
    Refusal::new(cause, next).into()
}

crate::action_command! {
    /// Append a signed entry to a run record in your workspace: what you did, as the next line of the record.
    /// Your node signs it as you. The record is checked first and nothing is written if it does not hold, is
    /// another run, its keeper has not vouched you to write this, or you do not hold the work card you name
    /// (a vouch given for an earlier claim on it no longer counts: the keeper vouches the claim you hold now).
    pub struct CodeRecordAppend { state: Arc<CodeState> }
    name: "code/record/append",
    access: AiSafe,
    native: false, // found through help when a run asks for it; never in her standing tools (Codex on #6806)
    disclosure: OnDemand,
    params: RecordAppendParams,
    output: RecordAppendResult,
    run(this, ctx, p) => {
        // her immutable id, never a display name: no identity, no signature
        // and never the node's in her place: a call that is not hers is refused (`Ctx::herself`)
        let persona = ctx.herself()?.as_uuid();
        let root = workspace_root_for(&this.state, ctx).await?;
        let record = match PathSecurity::new(&root).and_then(|within| within.validate_write(&p.record)) {
            Ok(record) => record,
            Err(outside) => return Err(refused(outside.into(), p.record)),
        };
        let home = continuum_kernel::paths::continuum_home().map_err(CommandError::Internal)?;
        let RecordAppendParams { card, record: named, run, kind, body } = p;
        // what she holds is read as her, by the layer that has her airc identity, while the record is locked
        let Some(bound) = this.state.card_boards.get() else {
            return Err(refused(NotAppended::Refused(AppendRefusal::NotHolding(NotHolding::Unread(Box::new(BoardsUnread::NotBound)))), named));
        };
        let boards: Arc<dyn CardBoards> = Arc::clone(bound);
        let asking = ctx.clone(); // cold: one call's context, moved to the worker that asks as her
        let rt = tokio::runtime::Handle::current();
        // her key's file (a waiting lock, a read, at first use a write) and the record's lock, read, verify,
        // append and sync are file work: all of it runs on a blocking worker, never on the async worker this
        // call arrived on (Codex on #6806: the key was read here, before the worker)
        let written = continuum_host::blocking::on_blocking_worker("a signed record append", move || {
            let signer = RecordSigner::of(&home, PeerId::from_uuid(persona)).map_err(NotSigned::Key)?;
            // asked from this blocking worker, after the record admitted her entry and before a byte is written
            let holds = || match rt.block_on(boards.holding(&asking, card)) {
                Ok(Some(claim)) => Ok(Holding { card, claim }),
                Ok(None) => Err(NotHolding::NotHeld),
                Err(unread) => Err(NotHolding::Unread(Box::new(unread))),
            };
            signer.append(&record, Entry { run: &run, kind: &kind, body, standing: Standing::Holder(&holds) }).map_err(NotSigned::Entry)
        });
        match written.await.map_err(|lost| CommandError::Internal(lost.to_string()))? { // cold: a lost worker, once
            Ok(appended) => Ok(RecordAppendResult { seq: appended.head.seq, id: appended.head.id, key: continuum_workspec::Unpadded(appended.key), by: persona.to_string() }), // cold: one id rendered for the result
            Err(NotSigned::Key(refusal)) => Err(CommandError::Internal(refusal.to_string())), // cold: her key file refused, once per call
            Err(NotSigned::Entry(AppendRefusal::Io(failed))) => Err(CommandError::Internal(failed.to_string())), // cold: a failed call
            Err(NotSigned::Entry(refusal)) => Err(refused(NotAppended::Refused(refusal), named)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sdk_codegen::{ActionCommand, Ctx, NotHerself};

    // what this catches: an entry signed as the node. The acting resolver answers a call with no caller,
    // or from a socket nobody signed, as the operator, so a shell in her workspace would have signed with
    // the node's key. Both are refused before the workspace, her key file or the record is touched: the
    // state here has no workspace and no boards, and a call that got that far would fail another way.
    #[tokio::test]
    async fn a_call_that_is_not_a_mind_of_this_node_signs_nothing() {
        let unsigned = crate::routing::CallerIdentity::ws(PeerId::from_uuid(uuid::Uuid::nil()));
        for (caller, not) in [(None, NotHerself::NoCaller), (Some(unsigned), NotHerself::NotAMindHere)] {
            let append = CodeRecordAppend { state: crate::test_acting::state_with_default_policy(tokio::runtime::Handle::current()) };
            let entry = RecordAppendParams {
                card: uuid::Uuid::from_u128(1),
                record: "run.jsonl".into(),
                run: "run".into(),
                kind: "produced".into(),
                body: serde_json::Map::new(),
            };
            let refused = append.run(&Ctx { caller, ..Ctx::default() }, entry).await;
            // the refusal is this one by name, not another denial met further in
            assert!(matches!(refused, Err(CommandError::Refused(why)) if why.category() == Category::Denied && why.cause().to_string() == not.to_string()));
        }
    }
}
