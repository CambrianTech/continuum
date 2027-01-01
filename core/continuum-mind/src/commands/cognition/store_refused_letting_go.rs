//! Why a mind still holds what she was asked to let go of: her store refused the write.

use crate::orm::OrmStoreError;
use crate::sdk_codegen::{Category, CommandError, NextMoves, NoMove, Refusal, RefusalCause};

#[derive(Debug, thiserror::Error)]
#[error("nothing was let go of: this mind's store refused the write, and her memory is as it was")]
pub(super) struct StoreRefusedLettingGo(#[source] pub(super) OrmStoreError);

impl RefusalCause for StoreRefusedLettingGo {
    fn category(&self) -> Category {
        Category::Invalid // the store that must hold the change is not able to: a precondition, not her rights
    }
}

impl From<StoreRefusedLettingGo> for CommandError {
    fn from(cause: StoreRefusedLettingGo) -> Self {
        Refusal::new(cause, NextMoves::None(NoMove::AwaitsAnother)).into()
    }
}
