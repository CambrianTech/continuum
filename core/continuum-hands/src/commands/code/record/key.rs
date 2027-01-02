//! `code/record/key`: the public half of the key a mind's run-record entries are signed with, and her id.
//!
//! A record's keeper admits a writer by a `vouched` entry naming the writer's key (spec, "Who may write to a
//! record"), so the keeper needs that key before her first entry exists. This is how she hands it over: she
//! reads it here and posts it on the card she holds. It is the same key `code/record/append` signs with, made
//! at first use. The private half is read on the blocking worker and never leaves it: nothing of it is in the
//! call, its result or a probe.

use std::sync::Arc;

use continuum_kernel::identity::record_signer::RecordSigner;
use continuum_kernel::identity::PeerId;
use continuum_workspec::Signs;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::modules::code::CodeState;
use crate::sdk_codegen::CommandError;

#[derive(Debug, Clone, Default, Serialize, Deserialize, TS, JsonSchema)]
#[ts(export, export_to = "../../../protocol/typescript/code/RecordKeyParams.ts")]
pub struct RecordKeyParams {}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../protocol/typescript/code/RecordKeyResult.ts")]
pub struct RecordKeyResult {
    /// The public key your record entries are signed with (base64url, unpadded): what a keeper's vouch names.
    #[ts(type = "string")]
    pub key: continuum_workspec::Unpadded<{ continuum_workspec::PUBLIC_KEY_LEN }>,
    /// Your immutable id: what your entries carry as `by`.
    pub by: String,
}

crate::action_command! {
    /// The public key your run-record entries are signed with, and your id. A record's keeper vouches this
    /// key before you can write to the record: post both on the card you hold for the run.
    pub struct CodeRecordKey { state: Arc<CodeState> }
    name: "code/record/key",
    access: AiSafe,
    native: false, // found through help when a run asks for it, like the append it serves
    disclosure: OnDemand,
    params: RecordKeyParams,
    output: RecordKeyResult,
    run(this, ctx, _p) => {
        // her immutable id, never a display name: the key is one mind's
        let Some(persona) = this.state.acting.acting_peer_id(ctx) else {
            return Err(CommandError::Internal("no acting identity yet: a record key is someone's".into()));
        };
        let home = continuum_kernel::paths::continuum_home().map_err(CommandError::Internal)?;
        // her key's file is a waiting lock, a read and at first use a write: file work, on a blocking worker
        let read = continuum_host::blocking::on_blocking_worker("a record key read", move || {
            RecordSigner::of(&home, PeerId::from_uuid(persona)).map(|signer| Signs::key(&signer))
        });
        match read.await.map_err(|lost| CommandError::Internal(lost.to_string()))? { // cold: a lost worker, once
            Ok(key) => Ok(RecordKeyResult { key: continuum_workspec::Unpadded(key), by: persona.to_string() }), // cold: one id rendered for the result
            Err(refusal) => Err(CommandError::Internal(refusal.to_string())), // cold: her key file refused, once per call
        }
    }
}
