//! `code/record/key`: the public half of the key a mind's run-record entries are signed with, and her id.
//!
//! A record's keeper admits a writer by a `vouched` entry naming the writer's key (spec, "Who may write to a
//! record"), so the keeper needs that key before her first entry exists. This is how she hands it over: she
//! reads it here and posts it on the card she holds. It is the same key `code/record/append` signs with, made
//! at first use. The private half is read on the blocking worker and never leaves it: nothing of it is in the
//! call, its result or a probe.

use continuum_kernel::identity::record_signer::RecordSigner;
use continuum_workspec::Signs;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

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
    pub struct CodeRecordKey;
    name: "code/record/key",
    access: AiSafe,
    native: false, // found through help when a run asks for it, like the append it serves
    disclosure: OnDemand,
    params: RecordKeyParams,
    output: RecordKeyResult,
    run(_this, ctx, _p) => {
        // her immutable id, never a display name: the key is one mind's
        // and never the node's in her place: a call that is not hers is refused (`Ctx::herself`)
        let persona = ctx.herself()?;
        let home = continuum_kernel::paths::continuum_home().map_err(CommandError::Internal)?;
        // her key's file is a waiting lock, a read and at first use a write: file work, on a blocking worker
        let read = continuum_host::blocking::on_blocking_worker("a record key read", move || {
            RecordSigner::of(&home, persona).map(|signer| Signs::key(&signer))
        });
        match read.await.map_err(|lost| CommandError::Internal(lost.to_string()))? { // cold: a lost worker, once
            Ok(key) => Ok(RecordKeyResult { key: continuum_workspec::Unpadded(key), by: persona.to_string() }), // cold: one id rendered for the result
            Err(refusal) => Err(CommandError::Internal(refusal.to_string())), // cold: her key file refused, once per call
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sdk_codegen::{ActionCommand, Category, Ctx};

    // what this catches: the command answering for the node. A call with no caller (a shell in her
    // workspace, 2027-01-02 on the M5) was given the node's id and the node's key; it is refused now,
    // before any key file is read or made.
    #[tokio::test]
    async fn a_call_made_as_no_one_is_given_no_key() {
        let refused = CodeRecordKey.run(&Ctx::default(), RecordKeyParams {}).await;
        assert!(matches!(refused, Err(CommandError::Refused(why)) if why.category() == Category::Denied));
    }
}
