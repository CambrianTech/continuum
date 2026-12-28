//! Speech out of the engine. A model that speaks is driven frame by frame on the context that already holds it, by the
//! fork's own pipeline (`mtmd_helper_gen_audio`); this is its typed handle. Samples stay in the pipeline's buffer and
//! are lent, never copied here. The order (say, read the prompt, then frames) is in the types.
use crate::mtmd::MtmdContext;
use crate::{sys, Context, Sampler};
use std::ffi::{CStr, CString};
use std::marker::PhantomData;
use std::num::NonZeroU32;
use std::ptr::NonNull;

/// What the model's samples are: interleaved 32-bit float PCM at this rate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpeechFormat {
    pub rate: NonZeroU32,
    pub channels: NonZeroU32,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SpeechRefused {
    #[error("this projector generates no audio")]
    Mute,
    #[error("the model states {rate} Hz and {channels} channels")]
    Format { rate: i32, channels: i32 },
    #[error("this context cannot run the model's speech pipeline")]
    Context,
    #[error("the context is of another model than this projector was loaded with")]
    OtherModel,
    #[error("the model has no such voice")]
    Voice,
    #[error("the model refuses this input")]
    Input,
    #[error("the context keeps no hidden state for the pipeline to read")]
    NoState,
    #[error("the speech pipeline refused with status {0}")]
    Status(i32),
    #[error("the pipeline's samples are not aligned as floats")]
    Unaligned,
}

/// One of the model's own voices, held until dropped.
pub struct Voice<'p> {
    bitmap: NonNull<sys::mtmd_bitmap>,
    of: PhantomData<&'p MtmdContext>,
}

impl Drop for Voice<'_> {
    fn drop(&mut self) {
        unsafe { sys::mtmd_bitmap_free(self.bitmap.as_ptr()) }
    }
}

impl MtmdContext {
    /// The format this model speaks in, or why it does not speak.
    pub fn speech(&self) -> Result<SpeechFormat, SpeechRefused> {
        let info = unsafe { sys::mtmd_gen_audio_get_info(self.ptr.as_ptr()) };
        if info.type_ == sys::mtmd_gen_audio_type_MTMD_GEN_AUDIO_TYPE_NONE {
            return Err(SpeechRefused::Mute);
        }
        let stated = SpeechRefused::Format { rate: info.sample_rate, channels: info.n_channels };
        let (Ok(rate), Ok(channels)) = (u32::try_from(info.sample_rate), u32::try_from(info.n_channels)) else {
            return Err(stated);
        };
        match (NonZeroU32::new(rate), NonZeroU32::new(channels)) {
            (Some(rate), Some(channels)) => Ok(SpeechFormat { rate, channels }),
            _ => Err(stated),
        }
    }

    /// The names of the model's own voices; the first is its default.
    pub fn voice_names(&self) -> impl Iterator<Item = &CStr> {
        (0..).map_while(move |nth| {
            let name = unsafe { sys::mtmd_gen_audio_voice_name(self.ptr.as_ptr(), nth) };
            (!name.is_null()).then(|| unsafe { CStr::from_ptr(name) })
        })
    }

    /// A voice of her own: a clip of it, mono 32-bit float PCM at the rate the model hears at. The model speaks in the
    /// voice of the clip; the clip is copied into the model's own form once, here, and not again per line.
    pub fn voice_of(&self, clip: &[f32]) -> Result<Voice<'_>, SpeechRefused> {
        let bitmap = unsafe { sys::mtmd_bitmap_init_from_audio(clip.len(), clip.as_ptr()) };
        NonNull::new(bitmap).map(|bitmap| Voice { bitmap, of: PhantomData }).ok_or(SpeechRefused::Voice)
    }

    /// One of the model's own voices by name.
    pub fn voice(&self, name: &CStr) -> Result<Voice<'_>, SpeechRefused> {
        let bitmap = unsafe { sys::mtmd_gen_audio_get_voice(self.ptr.as_ptr(), name.as_ptr()) };
        NonNull::new(bitmap).map(|bitmap| Voice { bitmap, of: PhantomData }).ok_or(SpeechRefused::Voice)
    }
}

/// What to say, and as whom. Everything else is the model's own default.
pub struct Saying<'a> {
    pub text: &'a str,
    pub voice: Option<&'a Voice<'a>>,
    /// The words of the voice's clip, for a model that clones more closely with them.
    pub clip_words: Option<&'a CStr>,
    pub seq: sys::llama_seq_id,
}

/// A model's mouth on one context. It keeps the pipeline's state between lines.
pub struct Speaker<'c, 'm> {
    pipeline: NonNull<sys::mtmd_helper_gen_audio>,
    lctx: &'c mut Context<'m>,
    format: SpeechFormat,
    of: PhantomData<&'c MtmdContext>,
}

impl Drop for Speaker<'_, '_> {
    fn drop(&mut self) {
        unsafe { sys::mtmd_helper_gen_audio_free(self.pipeline.as_ptr()) }
    }
}

impl<'c, 'm> Speaker<'c, 'm> {
    /// The context must keep hidden states (`ContextParams::embeddings`): the pipeline reads them for every frame.
    pub fn open(lctx: &'c mut Context<'m>, projector: &'c MtmdContext) -> Result<Self, SpeechRefused> {
        if unsafe { sys::llama_get_model(lctx.as_ptr()) } != projector.model.as_ptr().cast_const() {
            return Err(SpeechRefused::OtherModel);
        }
        let format = projector.speech()?;
        let pipeline = unsafe { sys::mtmd_helper_gen_audio_init(lctx.as_ptr(), projector.ptr.as_ptr()) };
        let pipeline = NonNull::new(pipeline).ok_or(SpeechRefused::Context)?;
        Ok(Self { pipeline, lctx, format, of: PhantomData })
    }

    pub fn format(&self) -> SpeechFormat {
        self.format
    }

    /// Begin a line. Its prompt is then read in steps, so whoever schedules the context can stop between them.
    pub fn say<'s>(&'s mut self, saying: &Saying<'_>) -> Result<Reading<'s, 'c, 'm>, SpeechRefused> {
        let mut input = unsafe { sys::mtmd_helper_gen_audio_inp_default() };
        input.stream = true;
        input.seq_id = saying.seq;
        input.prompt = saying.text.as_ptr().cast();
        input.prompt_len = saying.text.len();
        input.speaker_ref = match saying.voice {
            Some(voice) => voice.bitmap.as_ptr(),
            None => std::ptr::null_mut(),
        };
        input.speaker_ref_text = match saying.clip_words {
            Some(words) => words.as_ptr(),
            None => std::ptr::null(),
        };
        input.out_type = sys::mtmd_helper_gen_audio_outtype_MTMD_HELPER_GEN_AUDIO_OUTTYPE_PCM;
        unsafe { sys::mtmd_helper_gen_audio_reset(self.pipeline.as_ptr()) };
        match unsafe { sys::mtmd_helper_gen_audio_set_input(self.pipeline.as_ptr(), &input) } {
            0 => Ok(Reading { speaker: self }),
            2 => Err(SpeechRefused::Input),
            status => Err(SpeechRefused::Status(status)),
        }
    }
}

/// A line whose prompt is being read into the model.
pub struct Reading<'s, 'c, 'm> {
    speaker: &'s mut Speaker<'c, 'm>,
}

/// Where the reading of a prompt stands after one step.
pub enum Read<'s, 'c, 'm> {
    More(Reading<'s, 'c, 'm>),
    Whole(Speaking<'s, 'c, 'm>),
}

/// What the context holds for a line's next frame, each read on its own: the pipeline alone knows which it uses, and
/// refuses a step that lacks what it needs. A pipeline that makes its sound while its prompt is read decodes nothing
/// through the context, so there may be neither.
#[derive(Clone, Copy)]
struct Drives {
    /// The context has logits: a token is sampled from its last row for each frame.
    sampled: Sampled,
    /// The hidden state the next frame is made from: the context's after the prompt, then each frame's own.
    state: Option<NonNull<f32>>,
}

#[derive(Clone, Copy)]
enum Sampled {
    FromLogits,
    Nothing,
}

impl<'s, 'c, 'm> Reading<'s, 'c, 'm> {
    /// One batch of the prompt. `Whole` once the model has read all of it and can make frames.
    pub fn step(self) -> Result<Read<'s, 'c, 'm>, SpeechRefused> {
        let batch = i32::try_from(self.speaker.lctx.n_batch()).map_err(|_| SpeechRefused::Context)?;
        match unsafe { sys::mtmd_helper_gen_audio_step_prompt(self.speaker.pipeline.as_ptr(), batch) } {
            0 => {
                let lctx = self.speaker.lctx.as_ptr();
                // the whole-buffer readers answer null where the row readers report an error
                let (logits, states) = unsafe { (sys::llama_get_logits(lctx), sys::llama_get_embeddings(lctx)) };
                let sampled = if logits.is_null() { Sampled::Nothing } else { Sampled::FromLogits };
                let state = match states.is_null() {
                    true => None,
                    false => Some(NonNull::new(unsafe { sys::llama_get_embeddings_ith(lctx, -1) }).ok_or(SpeechRefused::NoState)?),
                };
                Ok(Read::Whole(Speaking { speaker: self.speaker, drives: Drives { sampled, state } }))
            }
            left if left > 0 => Ok(Read::More(self)),
            status => Err(SpeechRefused::Status(status)),
        }
    }
}

/// A line being spoken: frames one at a time, samples lent as they are made. A step takes the line and gives it back
/// only while it goes on, so a line that ended or was refused cannot be stepped again from a state the pipeline has let go.
pub struct Speaking<'s, 'c, 'm> {
    speaker: &'s mut Speaker<'c, 'm>,
    drives: Drives,
}

/// What one step of a line made.
pub enum Frame<'s, 'c, 'm> {
    Made(Speaking<'s, 'c, 'm>),
    /// The model ended the line; what the pipeline still holds is drained from here.
    Ended(Spoken<'s, 'c, 'm>),
}

/// A line the model ended. It makes no more frames; it lends the samples still inside the pipeline.
pub struct Spoken<'s, 'c, 'm> {
    speaker: &'s mut Speaker<'c, 'm>,
}

impl<'s, 'c, 'm> Speaking<'s, 'c, 'm> {
    /// The most frames a caller with no limit of its own should take; none when the model always ends a line itself.
    pub fn limit(&self) -> Option<NonZeroU32> {
        let frames = unsafe { sys::mtmd_helper_gen_audio_max_frames(self.speaker.pipeline.as_ptr()) };
        u32::try_from(frames).ok().and_then(NonZeroU32::new)
    }

    /// Make the next frame. Where the context has logits, the token is sampled here from its last row, as the pipeline
    /// expects; where it has none, nothing is sampled and the sampler is left as it was.
    pub fn frame(self, sampler: &mut Sampler) -> Result<Frame<'s, 'c, 'm>, SpeechRefused> {
        let sampled = match self.drives.sampled {
            Sampled::FromLogits => sampler.sample(self.speaker.lctx, -1),
            Sampled::Nothing => sys::LLAMA_TOKEN_NULL,
        };
        let state = match self.drives.state {
            Some(state) => state.as_ptr().cast_const(),
            None => std::ptr::null(),
        };
        let (mut next, mut ended) = (std::ptr::null(), false);
        let status = unsafe { sys::mtmd_helper_gen_audio_step_gen(self.speaker.pipeline.as_ptr(), sampled, state, &mut next, &mut ended) };
        if status != 0 {
            return Err(SpeechRefused::Status(status));
        }
        // the state a frame gives back is the pipeline's own, kept as given until the next step
        match (NonNull::new(next.cast_mut()), ended) {
            (Some(state), false) => Ok(Frame::Made(Speaking { speaker: self.speaker, drives: Drives { sampled: self.drives.sampled, state: Some(state) } })),
            _ => Ok(Frame::Ended(Spoken { speaker: self.speaker })),
        }
    }

    /// The samples made since the last call, lent from the pipeline until the next call. Empty while the pipeline is
    /// still gathering a window of frames.
    pub fn samples(&mut self) -> Result<&[f32], SpeechRefused> {
        self.speaker.samples()
    }

    /// Stop the line here, at the caller's own limit: what the pipeline holds is still drained.
    pub fn stop(self) -> Spoken<'s, 'c, 'm> {
        Spoken { speaker: self.speaker }
    }
}

impl Spoken<'_, '_, '_> {
    /// Push what the pipeline still holds through its decoder; `samples` then lends it.
    pub fn rest(&mut self) -> Result<(), SpeechRefused> {
        match unsafe { sys::mtmd_helper_gen_audio_flush(self.speaker.pipeline.as_ptr()) } {
            0 => Ok(()),
            status => Err(SpeechRefused::Status(status)),
        }
    }

    pub fn samples(&mut self) -> Result<&[f32], SpeechRefused> {
        self.speaker.samples()
    }
}

impl Speaker<'_, '_> {
    fn samples(&mut self) -> Result<&[f32], SpeechRefused> {
        let (mut rate, mut data, mut bytes) = (0, std::ptr::null(), 0);
        let status = unsafe { sys::mtmd_helper_gen_audio_get_output(self.pipeline.as_ptr(), &mut rate, &mut data, &mut bytes, std::ptr::null_mut()) };
        if status != 0 {
            return Err(SpeechRefused::Status(status));
        }
        let floats = data.cast::<f32>();
        if bytes == 0 || floats.is_null() {
            return Ok(&[]);
        }
        if !floats.is_aligned() {
            return Err(SpeechRefused::Unaligned);
        }
        Ok(unsafe { std::slice::from_raw_parts(floats, bytes / std::mem::size_of::<f32>()) })
    }
}

/// A voice name as the model spells it, from text a caller holds.
pub fn voice_name(name: &str) -> Result<CString, SpeechRefused> {
    CString::new(name).map_err(|_| SpeechRefused::Voice)
}
