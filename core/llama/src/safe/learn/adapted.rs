//! Which blocks an adapter is on, from the names of its tensors as the engine's own reader lists them. A depth asks for the
//! last N blocks and gets those of them that have a target: on a hybrid the last four may hold one, and a depth of one is
//! then the same adapter (the 35B, 2026-12-26: top 1 and top 4 cost the same because they were the same).

use std::collections::BTreeSet;
use std::ffi::{CStr, CString};
use std::path::Path;
use std::ptr::NonNull;

use crate::sys;

/// Why an adapter's blocks cannot be said.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BlocksUnknown {
    #[error("the engine could not read it as an adapter file")]
    Unreadable,
    #[error("a tensor's name is not text")]
    Unnamed,
    #[error("it names block {block} of a model of {n_layer}")]
    OutOfRange { block: u32, n_layer: u32 },
    #[error("it is on no block")]
    None,
    #[error("it names a lineage that is not one")]
    Lineage,
}

/// A file's header: its tensors' names and shapes, and none of their data.
struct Header(NonNull<sys::gguf_context>);

impl Header {
    fn read(path: &Path) -> Result<Self, BlocksUnknown> {
        let path = path.to_str().and_then(|path| CString::new(path).ok()).ok_or(BlocksUnknown::Unreadable)?;
        let params = sys::gguf_init_params { no_alloc: true, ctx: std::ptr::null_mut() };
        // SAFETY: `path` outlives the call, and no tensor context is asked for.
        NonNull::new(unsafe { sys::gguf_init_from_file(path.as_ptr(), params) }).map(Self).ok_or(BlocksUnknown::Unreadable)
    }

    fn names(&self) -> impl Iterator<Item = Result<&str, BlocksUnknown>> {
        // SAFETY: the context is live while `self` is, each index is below its count, and a name lives as long as it.
        let count = unsafe { sys::gguf_get_n_tensors(self.0.as_ptr()) };
        (0..count).map(|tensor| unsafe { CStr::from_ptr(sys::gguf_get_tensor_name(self.0.as_ptr(), tensor)) }.to_str().map_err(|_not_text| BlocksUnknown::Unnamed))
    }
}

impl Header {
    /// What it names under `key`: none when it has no such key, and within that none when what it has is not text.
    fn text(&self, key: &CStr) -> Option<Option<&CStr>> {
        // SAFETY: the context is live while `self` is; a value is read as text only once its type says it is, and lives as
        // long as the context.
        unsafe {
            let at = sys::gguf_find_key(self.0.as_ptr(), key.as_ptr());
            let is_text = || sys::gguf_get_kv_type(self.0.as_ptr(), at) == sys::gguf_type_GGUF_TYPE_STRING;
            (at >= 0).then(|| is_text().then(|| CStr::from_ptr(sys::gguf_get_val_str(self.0.as_ptr(), at))))
        }
    }
}

impl Drop for Header {
    fn drop(&mut self) {
        // SAFETY: this is the context's one owner.
        unsafe { sys::gguf_free(self.0.as_ptr()) }
    }
}

/// The blocks the adapter at `path` has a tensor on, in a model of `n_layer`. At least one.
pub fn adapted_blocks(path: &Path, n_layer: u32) -> Result<BTreeSet<u32>, BlocksUnknown> {
    let header = Header::read(path)?;
    let mut blocks = BTreeSet::new();
    for name in header.names() {
        // a tensor outside the blocks (an output head) has no number
        let Some(block) = name?.strip_prefix("blk.").and_then(|rest| rest.split('.').next()).and_then(|number| number.parse().ok()) else { continue };
        if block >= n_layer {
            return Err(BlocksUnknown::OutOfRange { block, n_layer });
        }
        blocks.insert(block);
    }
    if blocks.is_empty() { Err(BlocksUnknown::None) } else { Ok(blocks) }
}

/// The lineage the adapter file at `path` is of, read from its header alone. None only for one that has no such key, saved
/// before adapters named it: a key that says anything but a lineage is a damaged file, never an old one.
pub fn lineage_of_file(path: &Path) -> Result<Option<uuid::Uuid>, BlocksUnknown> {
    let header = Header::read(path)?;
    let Some(named) = header.text(c"adapter.lineage") else { return Ok(None) };
    named.and_then(|named| crate::safe::backend_init::parse_lineage(named.to_bytes())).map(Some).ok_or(BlocksUnknown::Lineage)
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: an adapter saved before lineages read as one of a lineage, or refused as unreadable, and so learned
    // into beside itself or never set aside; and a lineage read as text of another key.
    #[test]
    fn a_file_says_its_lineage_or_that_it_has_none() {
        let old = file(&["blk.0.attn_q.weight.lora_a"], b"x");
        assert_eq!(lineage_of_file(old.path()), Ok(None));
        let id = uuid::Uuid::from_u128(0x1234_5678_9abc_def0_1234_5678_9abc_def0);
        let path = CString::new(old.path().to_str().expect("test: a plain path")).expect("test: no nul");
        let says = |set: &dyn Fn(*mut sys::gguf_context)| {
            // SAFETY: the context is read, given one key, written back and freed here.
            unsafe {
                let read = sys::gguf_init_from_file(path.as_ptr(), sys::gguf_init_params { no_alloc: true, ctx: std::ptr::null_mut() });
                assert!(!read.is_null());
                set(read);
                assert!(sys::gguf_write_to_file(read, path.as_ptr(), true));
                sys::gguf_free(read);
            }
            lineage_of_file(old.path())
        };
        let text = |text: &str| {
            let text = CString::new(text).expect("test: no nul");
            // SAFETY: the context is live in `says`, and copies the text.
            says(&|file| unsafe { sys::gguf_set_val_str(file, c"adapter.lineage".as_ptr(), text.as_ptr()) })
        };
        assert_eq!(text(&id.simple().to_string()), Ok(Some(id)));
        for damaged in ["", "00000000000000000000000000000000", "c0ffee"] {
            assert_eq!(text(damaged), Err(BlocksUnknown::Lineage), "{damaged:?} is damage, not age");
        }
        // SAFETY: as above.
        assert_eq!(says(&|file| unsafe { sys::gguf_set_val_u32(file, c"adapter.lineage".as_ptr(), 7) }), Err(BlocksUnknown::Lineage), "a number is no lineage");
        assert_eq!(lineage_of_file(Path::new("/nowhere")), Err(BlocksUnknown::Unreadable));
    }

    /// A file of `tensors`, each holding `payload`, beside metadata that names a block too.
    fn file(tensors: &[&str], payload: &[u8]) -> tempfile::NamedTempFile {
        let at = tempfile::NamedTempFile::new().expect("test: a file");
        let text = |text: &str| CString::new(text).expect("test: no nul");
        let path = text(at.path().to_str().expect("test: a plain path"));
        // SAFETY: every context here is freed below, after its last use; the arena holds each tensor and its payload.
        unsafe {
            let arena = sys::ggml_init(sys::ggml_init_params { mem_size: 1 << 20, mem_buffer: std::ptr::null_mut(), no_alloc: false });
            let written = sys::gguf_init_empty();
            sys::gguf_set_val_str(written, text("general.name").as_ptr(), text("blk.5.attn_q.weight.lora_a").as_ptr());
            for name in tensors {
                let tensor = sys::ggml_new_tensor_1d(arena, sys::ggml_type_GGML_TYPE_I8, payload.len() as i64);
                std::ptr::copy_nonoverlapping(payload.as_ptr(), (*tensor).data.cast::<u8>(), payload.len());
                sys::ggml_set_name(tensor, text(name).as_ptr());
                sys::gguf_add_tensor(written, tensor);
            }
            assert!(sys::gguf_write_to_file(written, path.as_ptr(), false), "test: written");
            sys::gguf_free(written);
            sys::ggml_free(arena);
        }
        at
    }

    // what this catches (Codex on #6603): blocks read from anything but the tensors' names. The first reader scanned the
    // file's bytes, where a description or the weights themselves may spell one.
    #[test]
    fn only_a_tensors_name_puts_an_adapter_on_a_block() {
        let misleading = b"blk.6.attn_v.weight.lora_b";
        let adapter = file(&["blk.3.attn_q.weight.lora_a", "blk.3.attn_q.weight.lora_b", "blk.7.attn_v.weight.lora_a", "output.weight.lora_a"], misleading);
        assert_eq!(adapted_blocks(adapter.path(), 8), Ok(BTreeSet::from([3, 7])));
        assert_eq!(adapted_blocks(adapter.path(), 7), Err(BlocksUnknown::OutOfRange { block: 7, n_layer: 7 }), "another model's adapter");
        assert_eq!(adapted_blocks(file(&["output.weight.lora_a"], misleading).path(), 8), Err(BlocksUnknown::None), "an adapter on no block is not a depth");
        let not_one = tempfile::NamedTempFile::new().expect("test: a file");
        std::fs::write(not_one.path(), misleading).expect("test: written");
        assert_eq!(adapted_blocks(not_one.path(), 8), Err(BlocksUnknown::Unreadable));
    }
}
