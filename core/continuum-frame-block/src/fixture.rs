//! A real block in a temporary directory, for tests of whatever holds a [`Lease`]: frames are written, read and
//! given back through the same writer, reader and header a call uses.

use crate::{header, Announced, Lease, NewBlock, Plane, Reader, Release, Shot, Writer};
use continuum_frame::{
    ArrivalTime, CaptureSeq, CaptureTime, Generation, Matrix, Pixels, Range, Rotation, Siting, SourceId, Stated, Yuv,
};
use std::num::NonZeroU32;
use std::sync::{Arc, Mutex};

/// One camera track: I420 frames of one size, each a flat grey.
pub struct Camera {
    writer: Writer,
    reader: Reader,
    released: Arc<Mutex<Vec<Release>>>,
    size: (NonZeroU32, NonZeroU32),
    _dir: tempfile::TempDir,
}

fn pixels() -> Pixels {
    Pixels::I420(Yuv { matrix: Matrix::Bt601, range: Range::Limited, siting: Siting::Left, stated: Stated::CodecDefault })
}

impl Camera {
    pub fn new(source: SourceId, size: (NonZeroU32, NonZeroU32), slots: u8) -> Result<Self, String> {
        let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
        let half = size.0.get().div_ceil(2);
        let slot_len = crate::slot_bytes(pixels(), size, &[size.0.get(), half, half]).ok_or("the frame is too large")?;
        let writer = Writer::create(NewBlock {
            path: dir.path().join("camera.frames"),
            source,
            generation: Generation(1),
            slot_len,
            slots,
        })
        .map_err(|e| e.to_string())?;
        let released = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&released);
        let reader = Reader::open(
            Announced { path: writer.path().to_path_buf(), len: writer.mapped_len(), source, generation: Generation(1) },
            move |release| {
                if let Ok(mut released) = sink.lock() {
                    released.push(release);
                }
            },
        )
        .map_err(|e| e.to_string())?;
        Ok(Self { writer, reader, released, size, _dir: dir })
    }

    /// Give back to the writer every frame whose last holder has dropped.
    fn recycle(&mut self) -> Result<(), String> {
        let done = std::mem::take(&mut *self.released.lock().map_err(|e| e.to_string())?);
        done.into_iter().for_each(|release| {
            self.writer.release(release);
        });
        Ok(())
    }

    /// Write frame `seq`, every luma sample `luma`, and take its lease as the core would on its header.
    pub fn shoot(&mut self, seq: u64, luma: u8) -> Result<Lease, String> {
        self.recycle()?;
        let (width, height) = (self.size.0.get() as usize, self.size.1.get() as usize);
        let (half_w, half_h) = (width.div_ceil(2), height.div_ceil(2));
        let (y, chroma) = (vec![luma; width * height], vec![128u8; half_w * half_h]);
        let planes = [
            Plane { bytes: &y, stride: width as u32 },
            Plane { bytes: &chroma, stride: half_w as u32 },
            Plane { bytes: &chroma, stride: half_w as u32 },
        ];
        let written = self
            .writer
            .write(&Shot {
                seq: CaptureSeq(seq),
                captured_at: CaptureTime(seq),
                size: self.size,
                rotation: Rotation::R0,
                pixels: pixels(),
                planes: &planes,
            })
            .map_err(|skipped| skipped.to_string())?;
        let mut wire = Vec::new();
        header::encode_frame_into(&mut wire, &written);
        let SourceId(channel) = written.desc.id.source;
        let sent = header::parse_frame(channel as u16, &wire).map_err(|e| e.to_string())?;
        self.reader.admit(sent, ArrivalTime(seq)).map_err(|refused| refused.to_string())
    }

    /// Frames the writer skipped because every slot was held.
    pub fn skipped_held(&self) -> u64 {
        self.writer.counts().skipped_held
    }
}
