//! `code/record/open` and `code/record/keep`: a mind keeping a run's record (ACTIVITY-RECONCILER.md, rule 11).
//!
//! The mind that opens a record keeps it: her key signs `opened`, and every other writer is admitted by her
//! vouch. She does not write vouches by hand. She names the run's seats and the work card that carries each,
//! and `code/record/keep` makes the record admit exactly who holds those cards now: it asks the board who
//! holds each card while the record is locked, and writes the difference (`RecordSigner::keep`).
//!
//! A holder's key is read from her own signer on this node, so it is the key her entries will be signed with
//! and the node that vouches it is the node that holds its private half. A card held by an identity that is
//! not a mind of this node is reported as unseated: her key reaches a keeper only with proof, which is not
//! built. The seats are given with each call; the keeper's stored record of a run's seats is not built either.

use std::sync::Arc;

use continuum_kernel::identity::record_keep::Seats;
use continuum_kernel::identity::record_signer::RecordSigner;
use continuum_kernel::identity::PeerId;
use continuum_workspec::keeper::{Held, Holder, Seat, Unseated};
use continuum_workspec::Signs;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::super::git::workspace_root_for;
use super::super::github::card_verdict::{BoardsUnread, CardBoards, CardHolder};
use super::{refused, NotAppended, NotSigned};
use crate::code::path_security::PathSecurity;
use crate::modules::code::CodeState;
use crate::sdk_codegen::CommandError;

/// A document's id as her manual shows it: a string, with an example that reads as an id and names no
/// document, so a copied call fails on what it names and never on its shape.
fn document_id(_: &mut schemars::gen::SchemaGenerator) -> schemars::schema::Schema {
    let names_nothing = continuum_workspec::Id::of(&[]).to_string(); // cold: once, when the contract is published
    schemars::schema::Schema::Object(schemars::schema::SchemaObject {
        instance_type: Some(schemars::schema::InstanceType::String.into()),
        metadata: Some(Box::new(schemars::schema::Metadata { examples: vec![serde_json::Value::String(names_nothing)], ..Default::default() })),
        ..Default::default()
    })
}

#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema)]
#[ts(export, export_to = "../../../protocol/typescript/code/RecordOpenParams.ts")]
pub struct RecordOpenParams {
    /// The run record file to begin, relative to the workspace root. It must not hold a record yet.
    pub record: String,
    /// The run's name: every entry of the record carries it.
    pub run: String,
    /// The order this run fills: the id of its document (`sha256:` and 64 hex digits).
    #[ts(type = "string")]
    #[schemars(schema_with = "document_id")]
    pub order: continuum_workspec::Id,
    /// The recipe the order names: the id of its document.
    #[ts(type = "string")]
    #[schemars(schema_with = "document_id")]
    pub recipe: continuum_workspec::Id,
    /// The seats the recipe lets decide: once claimed, they may vouch too. None: you alone vouch.
    #[serde(default)]
    pub decides: Vec<String>,
}

/// One seat of the run and the work card that carries it.
#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema)]
#[ts(export, export_to = "../../../protocol/typescript/code/RecordSeat.ts")]
pub struct RecordSeat {
    /// The seat's name, as the recipe names it.
    pub seat: String,
    /// The work card on the board whose holder fills this seat.
    #[ts(type = "string")]
    pub card: uuid::Uuid,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema)]
#[ts(export, export_to = "../../../protocol/typescript/code/RecordKeepParams.ts")]
pub struct RecordKeepParams {
    /// The run record you keep, relative to the workspace root.
    pub record: String,
    /// The run this record is, exactly as its first entry names it.
    pub run: String,
    /// Every seat of the run with its work card. A vouch you gave for a card not listed here is withdrawn.
    pub seats: Vec<RecordSeat>,
}

/// Why a seat's holder was not vouched.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "../../../protocol/typescript/code/RecordUnseated.ts")]
pub enum RecordUnseated {
    /// She holds the card and this node has no proven key of hers: she is not a mind of this node.
    NoProvenKey,
    /// You hold the card yourself. A keeper holds no seat.
    KeeperHolds,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../protocol/typescript/code/RecordHeldUnseated.ts")]
pub struct RecordHeldUnseated {
    pub seat: String,
    pub why: RecordUnseated,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../protocol/typescript/code/RecordKeepResult.ts")]
pub struct RecordKeepResult {
    /// Vouches withdrawn: their card is no longer held by the claim and key they were given for.
    #[ts(type = "number")]
    pub withdrew: u64,
    /// Vouches given: each names the holder's key, her seat, the card and her claim on it.
    #[ts(type = "number")]
    pub vouched: u64,
    /// Seats whose card is held and whose holder was not vouched.
    pub unseated: Vec<RecordHeldUnseated>,
    /// The record's last entry after this pass: its place from 0, and its id.
    #[ts(type = "number")]
    pub seq: u64,
    #[ts(type = "string")]
    pub id: continuum_workspec::Id,
}

/// A run's seats as the caller's boards say they are held, each holder's key read from her own signer here.
struct BoardSeats<'a> {
    seats: &'a [RecordSeat],
    home: &'a std::path::Path,
    holder: &'a dyn Fn(uuid::Uuid) -> Result<CardHolder, BoardsUnread>,
}

impl Seats for BoardSeats<'_> {
    fn held(&self) -> Result<Vec<Seat<'_>>, Box<dyn std::error::Error + Send + Sync>> {
        let mut held = Vec::with_capacity(self.seats.len());
        for RecordSeat { seat, card } in self.seats {
            let now = match (self.holder)(*card)? {
                CardHolder::Vacant => Held::Vacant,
                CardHolder::By { who, claim, resident: false } => Held::By(Holder { who, claim, key: None }),
                CardHolder::By { who, claim, resident: true } => Held::By(Holder { who, claim, key: Some(Signs::key(&RecordSigner::of(self.home, PeerId::from_uuid(who))?)) }),
            };
            held.push(Seat { seat, card: *card, held: now });
        }
        Ok(held)
    }
}

crate::action_command! {
    /// Begin a run record in your workspace as its keeper: its first entry, signed by your node as you. You
    /// then keep the run: only you admit its other writers (`code/record/keep`). A file that already holds a
    /// record is refused.
    pub struct CodeRecordOpen { state: Arc<CodeState> }
    name: "code/record/open",
    access: AiSafe,
    native: false, // found through help by the mind that keeps a run; never in her standing tools
    disclosure: OnDemand,
    params: RecordOpenParams,
    output: super::RecordAppendResult,
    run(this, ctx, p) => {
        let persona = ctx.herself()?.as_uuid();
        let root = workspace_root_for(&this.state, ctx).await?;
        let record = match PathSecurity::new(&root).and_then(|within| within.validate_write(&p.record)) {
            Ok(record) => record,
            Err(outside) => return Err(refused(outside.into(), p.record)),
        };
        let home = continuum_kernel::paths::continuum_home().map_err(CommandError::Internal)?;
        let RecordOpenParams { record: named, run, order, recipe, decides } = p;
        let opened = continuum_workspec::record::Opened { order, recipe, decides };
        let serde_json::Value::Object(body) = serde_json::to_value(&opened).map_err(|why| CommandError::Internal(why.to_string()))? else { // cold: one entry's body
            return Err(CommandError::Internal("an opened entry's body is an object".into())); // cold: unreachable for this type
        };
        let written = continuum_host::blocking::on_blocking_worker("a run record opened", move || {
            let signer = RecordSigner::of(&home, PeerId::from_uuid(persona)).map_err(NotSigned::Key)?;
            signer.open(&record, &run, body).map_err(NotSigned::Entry)
        });
        match written.await.map_err(|lost| CommandError::Internal(lost.to_string()))? { // cold: a lost worker, once
            Ok(appended) => Ok(super::RecordAppendResult { seq: appended.head.seq, id: appended.head.id, key: continuum_workspec::Unpadded(appended.key), by: persona.to_string() }), // cold: one id rendered for the result
            Err(NotSigned::Key(refusal)) => Err(CommandError::Internal(refusal.to_string())), // cold: her key file refused, once per call
            Err(NotSigned::Entry(continuum_kernel::identity::record_append::AppendRefusal::Io(failed))) => Err(CommandError::Internal(failed.to_string())), // cold: a failed call
            Err(NotSigned::Entry(refusal)) => Err(refused(NotAppended::Refused(refusal), named)),
        }
    }
}

crate::action_command! {
    /// Make a run record you keep admit exactly who holds its seats now. Name every seat and its work card:
    /// a holder with a live claim is vouched (her key, her seat, that card and claim), and a vouch whose card
    /// was released, lapsed, taken by another or claimed again is withdrawn. Run it when a seat's card
    /// changes hands; running it again changes nothing. If the board cannot be read, nothing is written.
    pub struct CodeRecordKeep { state: Arc<CodeState> }
    name: "code/record/keep",
    access: AiSafe,
    native: false, // found through help by the mind that keeps a run; never in her standing tools
    disclosure: OnDemand,
    params: RecordKeepParams,
    output: RecordKeepResult,
    run(this, ctx, p) => {
        let persona = ctx.herself()?.as_uuid();
        let root = workspace_root_for(&this.state, ctx).await?;
        let record = match PathSecurity::new(&root).and_then(|within| within.validate_write(&p.record)) {
            Ok(record) => record,
            Err(outside) => return Err(refused(outside.into(), p.record)),
        };
        let home = continuum_kernel::paths::continuum_home().map_err(CommandError::Internal)?;
        let RecordKeepParams { record: named, run, seats } = p;
        let Some(bound) = this.state.card_boards.get() else {
            return Err(refused(NotAppended::Refused(continuum_kernel::identity::record_append::AppendRefusal::SeatsUnread(Box::new(BoardsUnread::NotBound))), named));
        };
        let boards: Arc<dyn CardBoards> = Arc::clone(bound);
        let asking = ctx.clone(); // cold: one call's context, moved to the worker that asks as her
        let rt = tokio::runtime::Handle::current();
        // the record's lock, its read and its writes, and each holder's key file, are file work: on a blocking
        // worker, where the board is asked once the record is locked
        let kept = continuum_host::blocking::on_blocking_worker("a keeper's pass over a run record", move || {
            let signer = RecordSigner::of(&home, PeerId::from_uuid(persona)).map_err(NotSigned::Key)?;
            let holder = |card: uuid::Uuid| rt.block_on(boards.holder(&asking, card));
            signer.keep(&record, &run, &BoardSeats { seats: &seats, home: &home, holder: &holder }).map_err(NotSigned::Entry)
        });
        match kept.await.map_err(|lost| CommandError::Internal(lost.to_string()))? { // cold: a lost worker, once
            Ok(kept) => Ok(RecordKeepResult {
                withdrew: kept.withdrew as u64,
                vouched: kept.vouched as u64,
                unseated: kept.unseated.into_iter().map(|(seat, why)| RecordHeldUnseated { seat, why: match why {
                    Unseated::NoProvenKey => RecordUnseated::NoProvenKey,
                    Unseated::KeeperHolds => RecordUnseated::KeeperHolds,
                } }).collect(), // cold: one pass's few seats
                seq: kept.head.seq,
                id: kept.head.id,
            }),
            Err(NotSigned::Key(refusal)) => Err(CommandError::Internal(refusal.to_string())), // cold: her key file refused, once per call
            Err(NotSigned::Entry(continuum_kernel::identity::record_append::AppendRefusal::Io(failed))) => Err(CommandError::Internal(failed.to_string())), // cold: a failed call
            Err(NotSigned::Entry(refusal)) => Err(refused(NotAppended::Refused(refusal), named)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sdk_codegen::{ActionCommand, Category, Ctx, NotHerself};

    // what this catches: a record opened or kept as the node. A call with no caller would sign `opened` with
    // the node's key and vouch writers under it; both verbs refuse it before the workspace, a key or the board
    // is touched (the state here has none of them).
    #[tokio::test]
    async fn a_call_made_as_no_one_opens_and_keeps_nothing() {
        let state = || crate::test_acting::state_with_default_policy(tokio::runtime::Handle::current());
        let zero: continuum_workspec::Id = serde_json::from_value(serde_json::Value::from(format!("sha256:{}", "0".repeat(64)))).expect("an id");
        let opened = CodeRecordOpen { state: state() }.run(&Ctx::default(), RecordOpenParams { record: "run.jsonl".into(), run: "run".into(), order: zero, recipe: zero, decides: Vec::new() }).await;
        let kept = CodeRecordKeep { state: state() }.run(&Ctx::default(), RecordKeepParams { record: "run.jsonl".into(), run: "run".into(), seats: Vec::new() }).await;
        for refused in [opened.map(|_| ()), kept.map(|_| ())] {
            assert!(matches!(refused, Err(CommandError::Refused(why)) if why.category() == Category::Denied && why.cause().to_string() == NotHerself::NoCaller.to_string()));
        }
    }
}
