//! The last graph a context's device completed, on the device's own clock (the fork's `llama_last_graph_gpu`): how
//! long its work ran, its span, and how long the device sat idle before it. It splits a step's wall time on the device
//! into work and waiting, so a slow step says which it was (`persona.engine.step_split`).

use std::time::Duration;

use super::Context;
use crate::sys;

/// One completed graph's device times.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GraphGpu {
    /// Its work, summed over its command buffers.
    pub busy: Duration,
    /// Its first start to its last end.
    pub span: Duration,
    /// The device idle between the previous graph's end and its start.
    pub gap: Duration,
}

/// One op kind's device time in a profiled graph.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
/// What an attention kernel read (the fork's `ggml_metal_timing_note_read`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Read {
    pub rows: u64,
    pub row_bytes: u64,
    pub listed: u64,
    pub variant: u64,
}

pub struct OpTime {
    /// ggml's name of the op that leads each kernel.
    pub op: &'static str,
    pub gpu: Duration,
    pub kernels: u32,
    /// The work those kernels handed the device: their threadgroups, and the threads over all of them. Two graphs of
    /// one shape that differ in time and not in work differ in what they read.
    pub groups: u64,
    pub threads: u64,
    /// The same kernels run once more straight after, for an op that reads what it does not write (an attention);
    /// zero otherwise. A second run much shorter than `gpu` means the first paid to reach the memory it reads.
    pub again: std::time::Duration,
    /// What the op's last kernel read, said by an attention and zero otherwise: the K/V rows it attends over, the bytes
    /// of one, the cells each query row lists, and the kernel's variant (the fork's `ggml_metal_timing_note_read`).
    pub read: Read,
}

impl Context<'_> {
    /// The next graph this context computes runs one kernel at a time where a backend can profile it, its device
    /// time kept by op (a measuring step, slower than production: ask it only for a step to be explained). A profiled
    /// step has no [`Context::last_graph_gpu`]; read [`Context::last_graph_ops`] once it landed.
    pub fn profile_next_graph(&mut self) {
        // SAFETY: `self` is a live context borrowed mutably; the call only marks its backends' next graph.
        unsafe { sys::llama_profile_next_graph(self.ptr.as_ptr()) }
    }

    /// The last profiled graph's device time by op, read after it landed; empty where no backend profiles.
    pub fn last_graph_ops(&self) -> Vec<OpTime> {
        const OPS: usize = 128; // more than ggml's op kinds: every kind that ran fits
        let mut got = [sys::llama_op_time { op: std::ptr::null(), gpu_us: 0, kernels: 0, groups: 0, threads: 0, again_us: 0, rows: 0, row_bytes: 0, listed: 0, variant: 0 }; OPS];
        // SAFETY: `self` is a live context; the call writes at most `OPS` entries into `got`.
        let n = unsafe { sys::llama_last_graph_ops(self.ptr.as_ptr(), got.as_mut_ptr(), OPS as i32) };
        got.iter()
            .take(usize::try_from(n).ok().map_or(0, |n| n.min(OPS)))
            .filter_map(|t| {
                // SAFETY: a written entry's `op` is ggml's static op name, a NUL-terminated string for the process.
                let op = (!t.op.is_null()).then(|| unsafe { std::ffi::CStr::from_ptr(t.op) })?.to_str().ok()?;
                Some(OpTime {
                    op,
                    gpu: Duration::from_micros(u64::try_from(t.gpu_us).ok()?),
                    kernels: u32::try_from(t.kernels).ok()?,
                    groups: u64::try_from(t.groups).ok()?,
                    threads: u64::try_from(t.threads).ok()?,
                    again: std::time::Duration::from_micros(u64::try_from(t.again_us).ok()?),
                    read: Read {
                        rows: u64::try_from(t.rows).ok()?,
                        row_bytes: u64::try_from(t.row_bytes).ok()?,
                        listed: u64::try_from(t.listed).ok()?,
                        variant: u64::try_from(t.variant).ok()?,
                    },
                })
            })
            .collect()
    }

    /// The last graph this context's device completed. Read after the step landed (its logits read or the context
    /// synchronized); `None` where no backend times its graphs (the CPU; CUDA until it does) or none completed yet.
    pub fn last_graph_gpu(&self) -> Option<GraphGpu> {
        let (mut busy, mut span, mut gap) = (0i64, 0i64, 0i64);
        // SAFETY: `self` is a live context; the call only reads its backends' last timings into the three locals.
        let known = unsafe { sys::llama_last_graph_gpu(self.ptr.as_ptr(), &mut busy, &mut span, &mut gap) };
        if !known {
            return None;
        }
        Some(GraphGpu {
            busy: Duration::from_micros(u64::try_from(busy).ok()?),
            span: Duration::from_micros(u64::try_from(span).ok()?),
            gap: Duration::from_micros(u64::try_from(gap).ok()?),
        })
    }
}
