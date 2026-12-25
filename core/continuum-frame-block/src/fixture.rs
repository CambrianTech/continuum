//! A real block in a temporary directory, for tests of whatever holds a [`Lease`]: frames are written, read and
//! given back through the same writer, reader and header a call uses.

use continuum_host::mapped_region::{MappedRegion, Mapping};
use crate::{header, Announced, BlockError, Lease, NewBlock, Opening, Plane, Reader, Refused, Release, Shot, Skipped, Writer};
use continuum_frame::{
    ArrivalTime, CaptureSeq, CaptureTime, Generation, Matrix, Pixels, Range, Rotation, Siting, SourceId, Stated, Yuv,
};
use std::num::NonZeroU32;
use std::sync::{Arc, Mutex};

/// Why the fixture has no frame to give.
#[derive(Debug, thiserror::Error)]
pub enum CameraError {
    #[error("the block's file: {0}")]
    File(#[from] std::io::Error),
    #[error("the frame is larger than a block can hold")]
    TooLarge,
    #[error("the writer skipped the frame: {0}")]
    Skipped(Skipped),
    #[error("the header did not cross: {0}")]
    Header(#[from] BlockError),
    #[error("the reader refused the frame: {0}")]
    Refused(#[from] Refused),
}

/// One camera track: I420 frames of one size, each a flat grey.
pub struct Camera<M = MappedRegion> {
    writer: Writer,
    reader: Reader<M>,
    released: Arc<Mutex<Vec<Release>>>,
    size: (NonZeroU32, NonZeroU32),
    _dir: tempfile::TempDir,
}

fn pixels() -> Pixels {
    Pixels::I420(Yuv { matrix: Matrix::Bt601, range: Range::Limited, siting: Siting::Left, stated: Stated::CodecDefault })
}

impl Camera {
    pub fn new(source: SourceId, size: (NonZeroU32, NonZeroU32), slots: u8) -> Result<Self, CameraError> {
        Self::held(source, size, slots, |mapping| mapping)
    }
}

impl<M: Mapping> Camera<M> {
    /// A camera whose reader holds its mapping as `hold` makes of it: the block layer's region where the
    /// holder is the core, which claims the mapping's memory.
    pub fn held(source: SourceId, size: (NonZeroU32, NonZeroU32), slots: u8, hold: impl FnOnce(MappedRegion) -> M) -> Result<Self, CameraError> {
        let dir = tempfile::tempdir()?;
        let half = size.0.get().div_ceil(2);
        let slot_len = crate::slot_bytes(pixels(), size, &[size.0.get(), half, half]).ok_or(CameraError::TooLarge)?;
        let writer = Writer::create(NewBlock {
            path: dir.path().join("camera.frames"),
            source,
            generation: Generation(1),
            slot_len,
            slots,
        })?;
        let released = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&released);
        let announced = Announced { path: writer.path().to_path_buf(), len: writer.mapped_len(), source, generation: Generation(1) };
        let reader = Reader::over(hold(announced.map()?), source, Generation(1), move |release| {
            sink.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(release); // unwrap_or_else: a poisoned list is still the releases emitted
        });
        Ok(Self { writer, reader, released, size, _dir: dir })
    }

    /// Give back to the writer every frame whose last holder has dropped.
    fn recycle(&mut self) {
        let mut released = self.released.lock().unwrap_or_else(std::sync::PoisonError::into_inner); // unwrap_or_else: a poisoned list is still the releases emitted
        let done = std::mem::take(&mut *released);
        drop(released);
        done.into_iter().for_each(|release| {
            self.writer.release(release);
        });
    }

    /// Write frame `seq`, every luma sample `luma`, and take its lease as the core would on its header.
    pub fn shoot(&mut self, seq: u64, luma: u8) -> Result<Lease<M>, CameraError> {
        self.recycle();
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
            .map_err(CameraError::Skipped)?;
        let mut wire = Vec::new();
        header::encode_frame_into(&mut wire, &written);
        let SourceId(channel) = written.desc.id.source;
        let sent = header::parse_frame(channel as u16, &wire)?;
        Ok(self.reader.admit(sent, ArrivalTime(seq))?)
    }

    /// The opening of this camera's block: what its track's close names. Every camera is generation 1, so two
    /// of one source are two openings of one wire binding, as a reconnect makes them.
    pub fn opening(&self) -> Opening {
        self.reader.opening()
    }

    /// Frames the writer skipped because every slot was held.
    pub fn skipped_held(&self) -> u64 {
        self.writer.counts().skipped_held
    }
}
