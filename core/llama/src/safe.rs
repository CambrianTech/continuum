//! Safe Rust wrapper over llama.cpp FFI.

use std::ffi::CString;
use std::marker::PhantomData;
use std::os::raw::c_char;
use std::path::Path;
use std::ptr::NonNull;
use std::sync::Once;

use crate::sys;

mod backend_init;
mod native_log;
pub use native_log::{set_native_log_sink, NativeLog, NativeLogSink};
pub use backend_init::*;
mod expert_eval_cb;
pub use expert_eval_cb::*;
mod chat;
pub use chat::{ChatCall, ChatMessage, ChatRefusal, ChatRender, ChatTemplates, Part, ReadBack, ReadBackMiss, ReasoningFormat, Said, SamplingKnobs, TurnSampler};
mod held;
pub use held::{BufferHeld, Held, Unaccounted};
mod learn;
mod optimizer_slots;
pub use optimizer_slots::{OptimizerLease, Role, Slot};
pub use learn::{adapted_blocks, lineage_of_file, BlocksUnknown, BufferType, Demoted, Finished, FreshGeometry, Label, WalkGeometry, ShadowMeasure, LearnRefusal, LearnRun, Learner, MemoryRole, MemoryRow, Flushed, Optimizer, OptimizerBlock, OptimizerStorage, OptimizerStore, Progress, Recovered, Refused, Reply, ReplyAdmission, Shadow, Walk, WalkUnit, Walked, Walking};
mod persona;
pub use persona::{BindRefusal, CheckpointHeader, DeviceMemory, IoFailure, IoStep, Kept, MoveDirection, MoveReceipt, MoveTime, PersonaBlocks, PersonaCheckpoint, PersonaOwner, PersonaRefusal, Page, PageRun, PoolMindsRefused, PoolRowsRefused, ResidencyHandle, ResidencyRefused};
mod decode_refusal;
mod device_account;
pub use device_account::DeviceAccount;
mod host_memory;
pub use host_memory::HostMemory;
mod lora_admitted;
pub use lora_admitted::{AdapterBuffer, LoraLoadRefused};
mod graph_gpu;
pub use graph_gpu::{GraphGpu, OpTime};
mod recover;
pub use recover::Recovery;
pub use decode_refusal::DecodeRefusal;
mod embed_refusal;
pub use embed_refusal::{Degenerate, EmbedRefusal};
mod position;
mod routing;
pub use routing::{RoutingCapture, RoutingCaptureRefused};
mod graph_slots;
mod encode_replay;
pub use encode_replay::EncodeCounts;
mod seq_genes;
pub use seq_genes::SeqGenesRefusal;
pub use position::{Pos, PosOutOfRange};

// ─── Tests ───────────────────────────────────────────────────────────────
#[cfg(test)]
mod tests;

#[cfg(all(test, feature = "embedding-model-tests"))]
mod embedding_output_tests;
