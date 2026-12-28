//! Sound into the engine as it arrives. A model that hears takes PCM in pushes, keeps its encoder's state between
//! them and gives rows ready for its own decoder (`mtmd_audio_stream`); this is its typed handle. Rows are lent from
//! the stream, never copied here. They are readable only by the text model this projector was loaded with.
use crate::mtmd::MtmdContext;
use crate::sys;
use std::marker::PhantomData;
use std::num::NonZeroU32;
use std::ptr::NonNull;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HearingRefused {
    #[error("this projector takes no audio as a stream")]
    Deaf,
    #[error("this projector was loaded with another model")]
    OtherModel,
    #[error("the model states an audio rate of {0} Hz")]
    Rate(i32),
    #[error("the model states rows {0} wide")]
    Width(i32),
    #[error("the stream did not open")]
    Unopened,
    #[error("the stream has ended")]
    Ended,
    #[error("the encoder failed")]
    Encoder,
}

/// Whether a pause is the end of the sound.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pause {
    /// The stream stays open: the rows of what was heard so far can be made.
    Open,
    /// Nothing more will be pushed.
    Over,
}

/// What one step made.
pub enum Heard<'s> {
    Rows(Rows<'s>),
    /// The encoder needs more sound before its next row.
    Wanting,
    /// The stream is over and every row has been given.
    Done,
}

/// Rows of one step, lent until the next step.
pub struct Rows<'s> {
    /// `rows * width` floats, row-major.
    pub values: &'s [f32],
    pub width: usize,
    /// These rows begin a new sequence: the caller drops its sequence before decoding them.
    pub starts_sequence: bool,
}

/// One listener's encoder state on a projector.
pub struct AudioStream<'p> {
    stream: NonNull<sys::mtmd_audio_stream>,
    rate: NonZeroU32,
    width: usize,
    of: PhantomData<(&'p MtmdContext, &'p crate::Model)>,
}

impl Drop for AudioStream<'_> {
    fn drop(&mut self) {
        unsafe { sys::mtmd_audio_stream_free(self.stream.as_ptr()) }
    }
}

impl MtmdContext {
    /// Open a stream of sound into `model`, the one this projector was loaded with, with the model's own step. The
    /// stream borrows both: the projector keeps only the model's address, so the borrow is what keeps it loaded.
    pub fn hear<'p>(&'p self, model: &'p crate::Model) -> Result<AudioStream<'p>, HearingRefused> {
        if model.as_ptr() != self.model.as_ptr() {
            return Err(HearingRefused::OtherModel);
        }
        if !unsafe { sys::mtmd_support_audio_stream(self.ptr.as_ptr()) } {
            return Err(HearingRefused::Deaf);
        }
        let stated = unsafe { sys::mtmd_get_audio_sample_rate(self.ptr.as_ptr()) };
        let rate = u32::try_from(stated).ok().and_then(NonZeroU32::new).ok_or(HearingRefused::Rate(stated))?;
        let stated = unsafe { sys::llama_model_n_embd_inp(model.as_ptr()) };
        let width = usize::try_from(stated).ok().filter(|width| *width > 0).ok_or(HearingRefused::Width(stated))?;
        let params = unsafe { sys::mtmd_audio_stream_params_default() };
        let stream = unsafe { sys::mtmd_audio_stream_init(self.ptr.as_ptr(), params) };
        let stream = NonNull::new(stream).ok_or(HearingRefused::Unopened)?;
        Ok(AudioStream { stream, rate, width, of: PhantomData })
    }
}

impl AudioStream<'_> {
    /// The rate the pushed samples must already be at.
    pub fn rate(&self) -> NonZeroU32 {
        self.rate
    }

    /// Sound as it arrives: mono 32-bit float PCM at `rate`.
    pub fn push(&mut self, pcm: &[f32]) -> Result<(), HearingRefused> {
        match unsafe { sys::mtmd_audio_stream_push(self.stream.as_ptr(), pcm.as_ptr(), pcm.len()) } {
            0 => Ok(()),
            _ => Err(HearingRefused::Ended),
        }
    }

    /// Pad what was pushed so every pending row can be made.
    pub fn pause(&mut self, pause: Pause) -> Result<(), HearingRefused> {
        match unsafe { sys::mtmd_audio_stream_flush(self.stream.as_ptr(), pause == Pause::Over) } {
            0 => Ok(()),
            _ => Err(HearingRefused::Ended),
        }
    }

    /// The next decoder rows. `last` is the token sampled from the previous row; none before the first.
    pub fn step(&mut self, last: Option<sys::llama_token>) -> Result<Heard<'_>, HearingRefused> {
        let last = match last {
            Some(token) => token,
            None => sys::LLAMA_TOKEN_NULL,
        };
        let made = unsafe { sys::mtmd_audio_stream_step(self.stream.as_ptr(), last) };
        let rows = match usize::try_from(made) {
            Ok(0) => return Ok(Heard::Wanting),
            Ok(rows) => rows,
            Err(_) if made == -1 => return Ok(Heard::Done),
            Err(_) => return Err(HearingRefused::Encoder),
        };
        let values = unsafe { sys::mtmd_audio_stream_get_output_embd(self.stream.as_ptr()) };
        if values.is_null() {
            return Err(HearingRefused::Encoder);
        }
        Ok(Heard::Rows(Rows {
            values: unsafe { std::slice::from_raw_parts(values, rows * self.width) },
            width: self.width,
            starts_sequence: unsafe { sys::mtmd_audio_stream_is_seq_start(self.stream.as_ptr()) },
        }))
    }
}
