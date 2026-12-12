//! Writing a model's chat template into its GGUF (`tokenizer.chat_template`), the one place a model's chat
//! format lives (card 5a8d3276). A GGUF published without one is not servable (`llama::NO_TEMPLATE`): Soren's
//! `continuum-ai/qwen3.5-4b-code-forged-GGUF` carried none, so ChatML rendered his reasoning as speech and his
//! calls as text (the IntelMac, 2026-12-12).
//!
//! The rewrite changes the header only. The key-value section and the tensor table are copied as bytes, the new
//! key is appended, the data section is re-aligned and copied byte for byte. Tensor offsets are relative to the
//! data section, so no tensor is read, decoded or re-encoded, and the weights' bytes are unchanged.

use std::fs::File;
use std::io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;

const MAGIC: &[u8; 4] = b"GGUF";
const KEY: &str = "tokenizer.chat_template";
const ALIGNMENT_KEY: &str = "general.alignment";
/// GGUF's alignment when `general.alignment` is absent (ggml `GGUF_DEFAULT_ALIGNMENT`).
const DEFAULT_ALIGNMENT: u64 = 32;
const TYPE_U32: u32 = 4;
const TYPE_STRING: u32 = 8;
const TYPE_ARRAY: u32 = 9;

/// Why a template could not be written.
#[derive(Debug, thiserror::Error)]
pub enum TemplateWriteError {
    #[error("gguf io: {0}")]
    Io(#[from] std::io::Error),
    #[error("not a GGUF v2/v3 file: {0}")]
    Format(String),
    #[error("{0} already carries a chat template; the model's own is never replaced")]
    AlreadyHasOne(String),
}

/// The header's layout: where each section starts and ends, as read from `src`.
struct Layout {
    version: u32,
    n_tensors: u64,
    n_kv: u64,
    kv: std::ops::Range<u64>,
    tensors: std::ops::Range<u64>,
    alignment: u64,
    data_start: u64,
}

/// Write `src` to `dest` with `template` as its `tokenizer.chat_template`. Refuses a GGUF that already carries
/// one. Returns the data section's length, which is the same in both files.
pub fn write_chat_template(src: &Path, dest: &Path, template: &str) -> Result<u64, TemplateWriteError> {
    let mut input = BufReader::new(File::open(src)?);
    let layout = read_layout(&mut input, src)?;
    let mut out = BufWriter::new(File::create(dest)?);
    out.write_all(MAGIC)?;
    out.write_all(&layout.version.to_le_bytes())?;
    out.write_all(&layout.n_tensors.to_le_bytes())?;
    out.write_all(&(layout.n_kv + 1).to_le_bytes())?;
    copy_range(&mut input, &mut out, layout.kv.clone())?;
    write_string(&mut out, KEY)?;
    out.write_all(&TYPE_STRING.to_le_bytes())?;
    write_string(&mut out, template)?;
    copy_range(&mut input, &mut out, layout.tensors.clone())?;
    let header_end = layout.tensors.end - layout.kv.start + 24 + added_len(template);
    let pad = header_end.next_multiple_of(layout.alignment) - header_end;
    out.write_all(&vec![0u8; usize::try_from(pad).map_err(|_| TemplateWriteError::Format("padding".into()))?])?;
    input.seek(SeekFrom::Start(layout.data_start))?;
    let copied = std::io::copy(&mut input, &mut out)?;
    out.flush()?;
    Ok(copied)
}

/// Bytes the new key-value pair adds: the key string, its type, the value string.
fn added_len(template: &str) -> u64 {
    (8 + KEY.len() as u64) + 4 + (8 + template.len() as u64)
}

fn read_layout(r: &mut BufReader<File>, src: &Path) -> Result<Layout, TemplateWriteError> {
    let mut magic = [0u8; 4];
    r.read_exact(&mut magic)?;
    if &magic != MAGIC {
        return Err(TemplateWriteError::Format(format!("{}: bad magic", src.display())));
    }
    let version = read_u32(r)?;
    if !(2..=3).contains(&version) {
        return Err(TemplateWriteError::Format(format!("{}: version {version}", src.display())));
    }
    let n_tensors = read_u64(r)?;
    let n_kv = read_u64(r)?;
    let kv_start = r.stream_position()?;
    let mut alignment = DEFAULT_ALIGNMENT;
    for _ in 0..n_kv {
        let key = read_string(r)?;
        let ty = read_u32(r)?;
        if key == KEY {
            return Err(TemplateWriteError::AlreadyHasOne(src.display().to_string()));
        }
        if key == ALIGNMENT_KEY && ty == TYPE_U32 {
            alignment = u64::from(read_u32(r)?);
            continue;
        }
        skip_value(r, ty)?;
    }
    let kv_end = r.stream_position()?;
    for _ in 0..n_tensors {
        skip_string(r)?;
        let n_dims = read_u32(r)?;
        r.seek_relative(i64::from(n_dims) * 8 + 4 + 8)?;
    }
    let tensors_end = r.stream_position()?;
    if alignment == 0 {
        return Err(TemplateWriteError::Format(format!("{}: alignment 0", src.display())));
    }
    Ok(Layout {
        version,
        n_tensors,
        n_kv,
        kv: kv_start..kv_end,
        tensors: kv_end..tensors_end,
        alignment,
        data_start: tensors_end.next_multiple_of(alignment),
    })
}

/// Skip one value of GGUF type `ty`.
fn skip_value(r: &mut BufReader<File>, ty: u32) -> Result<(), TemplateWriteError> {
    match ty {
        TYPE_STRING => skip_string(r),
        TYPE_ARRAY => {
            let elem = read_u32(r)?;
            let count = read_u64(r)?;
            match fixed_size(elem) {
                Some(size) => {
                    let bytes = count.checked_mul(size).and_then(|b| i64::try_from(b).ok());
                    r.seek_relative(bytes.ok_or_else(|| TemplateWriteError::Format("array too large".into()))?)?;
                    Ok(())
                }
                None => (0..count).try_for_each(|_| skip_value(r, elem)),
            }
        }
        other => {
            let size = fixed_size(other).ok_or_else(|| TemplateWriteError::Format(format!("value type {other}")))?;
            r.seek_relative(size as i64)?;
            Ok(())
        }
    }
}

/// Byte size of a fixed-size GGUF type (u8 0, i8 1, u16 2, i16 3, u32 4, i32 5, f32 6, bool 7, u64 10, i64 11,
/// f64 12); `None` for a string or an array.
fn fixed_size(ty: u32) -> Option<u64> {
    match ty {
        0 | 1 | 7 => Some(1),
        2 | 3 => Some(2),
        4..=6 => Some(4),
        10..=12 => Some(8),
        _ => None,
    }
}

fn read_u32(r: &mut impl Read) -> std::io::Result<u32> {
    let mut b = [0u8; 4];
    r.read_exact(&mut b)?;
    Ok(u32::from_le_bytes(b))
}

fn read_u64(r: &mut impl Read) -> std::io::Result<u64> {
    let mut b = [0u8; 8];
    r.read_exact(&mut b)?;
    Ok(u64::from_le_bytes(b))
}

fn read_string(r: &mut BufReader<File>) -> Result<String, TemplateWriteError> {
    let len = usize::try_from(read_u64(r)?).map_err(|_| TemplateWriteError::Format("string length".into()))?;
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf)?;
    String::from_utf8(buf).map_err(|e| TemplateWriteError::Format(format!("key not utf-8: {e}")))
}

fn skip_string(r: &mut BufReader<File>) -> Result<(), TemplateWriteError> {
    let len = i64::try_from(read_u64(r)?).map_err(|_| TemplateWriteError::Format("string length".into()))?;
    r.seek_relative(len)?;
    Ok(())
}

fn write_string(w: &mut impl Write, s: &str) -> std::io::Result<()> {
    w.write_all(&(s.len() as u64).to_le_bytes())?;
    w.write_all(s.as_bytes())
}

fn copy_range(r: &mut BufReader<File>, w: &mut impl Write, range: std::ops::Range<u64>) -> std::io::Result<()> {
    r.seek(SeekFrom::Start(range.start))?;
    std::io::copy(&mut r.by_ref().take(range.end - range.start), w)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use candle_core::quantized::gguf_file::{self, Content, Value};
    use candle_core::quantized::{GgmlDType, QTensor};
    use candle_core::{Device, Tensor};

    fn written_gguf(path: &Path, metadata: &[(&str, &Value)]) {
        let a = QTensor::quantize(&Tensor::arange(0f32, 64., &Device::Cpu).expect("test: tensor"), GgmlDType::F32)
            .expect("test: qtensor");
        let b = QTensor::quantize(&Tensor::ones(96, candle_core::DType::F32, &Device::Cpu).expect("test: tensor"), GgmlDType::F32)
            .expect("test: qtensor");
        let mut f = File::create(path).expect("test: create");
        gguf_file::write(&mut f, metadata, &[("a", &a), ("b", &b)]).expect("test: write gguf");
    }

    fn data_section(path: &Path) -> Vec<u8> {
        let mut f = File::open(path).expect("test: open");
        let content = Content::read(&mut f).expect("test: read gguf");
        let mut bytes = Vec::new();
        f.seek(SeekFrom::Start(content.tensor_data_offset)).expect("test: seek");
        f.read_to_end(&mut bytes).expect("test: read data");
        bytes
    }

    // what this catches: the written GGUF reads back with every key it had plus the template, every tensor
    // at its offset, and a data section identical byte for byte (no tensor re-encoded), across arrays and the
    // re-padding the longer header needs.
    #[test]
    fn a_template_is_added_and_the_weights_are_untouched() {
        let dir = tempfile::tempdir().expect("test: tempdir");
        let (src, dest) = (dir.path().join("in.gguf"), dir.path().join("out.gguf"));
        let arch = Value::String("qwen35".into());
        let tokens = Value::Array(vec![Value::String("<think>".into()), Value::String("</think>".into())]);
        let ids = Value::Array(vec![Value::I32(7), Value::I32(9)]);
        written_gguf(&src, &[("general.architecture", &arch), ("tokenizer.ggml.tokens", &tokens), ("ids", &ids)]);
        let template = "{%- for m in messages %}<|im_start|>{{ m.role }}\n{{ m.content }}<|im_end|>\n{%- endfor %}";
        let copied = write_chat_template(&src, &dest, template).expect("written");

        let read = Content::read(&mut File::open(&dest).expect("test: open")).expect("test: reads back");
        let original = Content::read(&mut File::open(&src).expect("test: open")).expect("test: reads back");
        assert_eq!(read.metadata.get(KEY).and_then(|v| v.to_string().ok()).map(String::as_str), Some(template));
        for key in original.metadata.keys() {
            assert!(read.metadata.contains_key(key), "{key} kept");
        }
        assert_eq!(read.metadata.len(), original.metadata.len() + 1);
        for (name, info) in &original.tensor_infos {
            assert_eq!(read.tensor_infos[name].offset, info.offset, "{name} at its offset");
        }
        assert_eq!(read.tensor_data_offset % DEFAULT_ALIGNMENT, 0, "the data section stays aligned");
        let data = data_section(&dest);
        assert_eq!(data, data_section(&src), "the weights' bytes are unchanged");
        assert_eq!(copied, data.len() as u64);
    }

    // what this catches: a model's own template is never overwritten.
    #[test]
    fn a_gguf_that_carries_a_template_is_refused() {
        let dir = tempfile::tempdir().expect("test: tempdir");
        let (src, dest) = (dir.path().join("in.gguf"), dir.path().join("out.gguf"));
        let own = Value::String("{{ messages }}".into());
        written_gguf(&src, &[(KEY, &own)]);
        assert!(matches!(write_chat_template(&src, &dest, "x"), Err(TemplateWriteError::AlreadyHasOne(_))));
    }
}
