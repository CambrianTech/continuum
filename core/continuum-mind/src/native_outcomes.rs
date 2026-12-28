//! What each of the mind's native tools says its result means (ONE-ACT 6b): every native tool
//! projects its outcome (`natives_without_an_outcome` = 0, pinned in core's
//! registry contract), so a failure a verb returns as data never renders as a success.
//!
//! Most of these verbs have no failure state in their result: every failure is a refusal
//! (`Err`), so a result is the work done (`refusals_only`). The one that reports a partial
//! failure as data reads its own result.

use crate::activity::{
    ActivityArchive, ActivityClose, ActivityInvite, ActivityInviteResult, ActivityOpen, ActivityProtect, ActivityRecipes, ActivitySpawn,
};
use crate::commands::focus::{continue_::FocusContinue, mute::FocusMute, nudge::FocusNudge};
use crate::room::{RoomJoin, RoomLeave, RoomList, RoomMembers};
use crate::sdk_codegen::{ProjectsOutcome, ToolVerdict};
use crate::work::submission::{WorkReview, WorkSubmission, WorkSubmit};
use crate::work::{WorkClaim, WorkCreate, WorkGet, WorkHeartbeat, WorkList, WorkNote, WorkRelease, WorkState};

/// An invite fails only when nobody it named joined: one that joined some reports the rest
/// in `failed`, and is the invite done.
impl ProjectsOutcome for ActivityInvite {
    fn outcome(output: &ActivityInviteResult) -> ToolVerdict {
        ToolVerdict::of_success(!output.joined.is_empty() || output.failed.is_empty())
    }
}

crate::register_outcome!(ActivityInvite);
crate::register_outcome!(ActivityOpen, refusals_only);
crate::register_outcome!(ActivityClose, refusals_only);
crate::register_outcome!(ActivitySpawn, refusals_only);
crate::register_outcome!(ActivityRecipes, refusals_only);
crate::register_outcome!(ActivityArchive, refusals_only);
crate::register_outcome!(ActivityProtect, refusals_only);
crate::register_outcome!(RoomMembers, refusals_only);
crate::register_outcome!(RoomList, refusals_only);
crate::register_outcome!(RoomJoin, refusals_only);
crate::register_outcome!(RoomLeave, refusals_only);
crate::register_outcome!(WorkClaim, refusals_only);
crate::register_outcome!(WorkCreate, refusals_only);
crate::register_outcome!(WorkGet, refusals_only);
crate::register_outcome!(WorkHeartbeat, refusals_only);
crate::register_outcome!(WorkList, refusals_only);
impl ProjectsOutcome for WorkNote {
    fn outcome(output: &crate::work::WorkNoteResult) -> ToolVerdict {
        use crate::work::{AfterNote, WorkNoteResult};
        match output {
            WorkNoteResult::Recorded { after, .. } | WorkNoteResult::Unchanged { after, .. } => match after {
                AfterNote::Yield => ToolVerdict::SucceededAndYielded,
                AfterNote::Continue => ToolVerdict::Succeeded,
            },
        }
    }
}
crate::register_outcome!(WorkNote);
crate::register_outcome!(WorkRelease, refusals_only);
crate::register_outcome!(WorkState, refusals_only);
// A review's `outcome` is its verdict on the work (Passed/Failed), published either way.
crate::register_outcome!(WorkReview, refusals_only);
crate::register_outcome!(WorkSubmission, refusals_only);
crate::register_outcome!(WorkSubmit, refusals_only);
crate::register_outcome!(FocusContinue, refusals_only);
crate::register_outcome!(FocusMute, refusals_only);
crate::register_outcome!(FocusNudge, refusals_only);

// What this catches: schema drift or a refusal ending her turn, or a
// successful, explicitly final ledger save requiring another generation.
#[cfg(test)]
#[test]
fn note_projects_her_turn_choice_only_from_a_complete_receipt() {
    use crate::sdk_codegen::{read_outcome, ActVerdict};
    use serde_json::json;
    for noted in ["recorded", "unchanged"] {
        for (after, expected) in [
            ("yield", ToolVerdict::SucceededAndYielded),
            ("continue", ToolVerdict::Succeeded),
        ] {
            let value = json!({"noted": noted, "room": "test", "after": after, "since_ms": 8});
            let (verdict, handle) = read_outcome::<WorkNote>(&value);
            assert_eq!(verdict, ActVerdict::Declared(expected));
            assert!(verdict.succeeded());
            assert_eq!(handle, None);
        }
    }
    for incomplete in [
        json!({"noted":"recorded","room":"test"}),
        json!({"noted":"unchanged","room":"test","after":"yield"}),
        json!({"after":"yield","error":"refused"}),
    ] {
        assert_eq!(read_outcome::<WorkNote>(&incomplete).0, ActVerdict::Undecodable);
    }
}
