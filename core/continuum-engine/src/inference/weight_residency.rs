//! Weight residency — WHERE the model's weights were allocated, per backend, as
//! the engine reports it on `/props` (`model_weight_buffers`, fork commit
//! 3ca60da3c). A fact on a CHANNEL, not a console line (Joel, 2026-09-05:
//! "stdout is never a transport"). The offload banner and `n_gpu_layers` both
//! echo the REQUEST; this is the allocation.
//!
//! `None` from the parser means the engine predates the field — CHANNEL
//! UNAVAILABLE, a different fact from "on the CPU"; callers fall back to the
//! stderr arms and say so, never read absence as a placement.

/// Bytes of model weights per backend buffer type, e.g. `("Metal", 4_700_000_000)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WeightResidency {
    pub per_backend: Vec<(String, u64)>,
}

impl WeightResidency {
    /// Parse `/props`'s `model_weight_buffers`; `None` when the field is absent
    /// (older engine) or malformed.
    pub fn from_props(props: &serde_json::Value) -> Option<Self> {
        let arr = props.get("model_weight_buffers")?.as_array()?;
        let mut per_backend = Vec::with_capacity(arr.len());
        for b in arr {
            let name = b.get("backend")?.as_str()?.to_string();
            let bytes = b.get("size_bytes")?.as_u64()?;
            per_backend.push((name, bytes));
        }
        Some(Self { per_backend })
    }

    /// Bytes on an ACCELERATOR — every backend that is not host memory. Host-side
    /// buffer types: `CPU`, `CPU_Mapped`, `CPU_REPACK`, `*_Host` (CUDA pinned host
    /// memory is still RAM), and BLAS (Accelerate on a Mac runs on the CPU).
    pub fn accelerator_bytes(&self) -> u64 {
        self.per_backend
            .iter()
            .filter(|(name, _)| !is_host_backend(name))
            .map(|(_, b)| *b)
            .sum()
    }

    pub fn total_bytes(&self) -> u64 {
        self.per_backend.iter().map(|(_, b)| *b).sum()
    }

    /// Where these weights live, as a lane placement, or `None` when the engine's account
    /// does not decide it (card 22aa3379; Codex's terms on it):
    /// - every byte in host memory: `Cpu`;
    /// - weights on a known GPU backend: `Gpu`, even beside host buffers, since a fully
    ///   offloaded lane still keeps some (Metal=4.7GB CPU_Mapped=0.3GB), so a host staging
    ///   buffer never makes a GPU lane read as CPU;
    /// - no bytes, or any non-host backend this does not know: `None`, fail closed.
    pub fn observed_placement(&self) -> Option<crate::inference::llama_server::LanePlacement> {
        use crate::inference::llama_server::LanePlacement;
        if self.total_bytes() == 0 {
            return None;
        }
        let accelerators: Vec<&str> = self
            .per_backend
            .iter()
            .filter(|(name, bytes)| *bytes > 0 && !is_host_backend(name))
            .map(|(name, _)| name.as_str())
            .collect();
        if accelerators.is_empty() {
            return Some(LanePlacement::Cpu);
        }
        accelerators
            .iter()
            .all(|name| is_gpu_backend(name))
            .then_some(LanePlacement::Gpu)
    }

    /// One line for a probe or a refusal message: `Metal=4.7GB CPU_Mapped=0.3GB`.
    pub fn summary(&self) -> String {
        self.per_backend
            .iter()
            .map(|(n, b)| format!("{n}={:.2}GB", *b as f64 / 1e9))
            .collect::<Vec<_>>()
            .join(" ")
    }
}

/// One buffer type's allocation in the serving context, as the engine reports it on `/props`
/// (`memory_breakdown`, fork #25): weights (model), KV cache (context), compute buffers.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub struct BufferUse {
    pub buffer_type: String,
    pub model_bytes: u64,
    pub context_bytes: u64,
    pub compute_bytes: u64,
}

/// The serving context's whole footprint per buffer type, as the engine allocated it. The lane's
/// footprint where no process reading exists (Windows/WDDM attributes VRAM to no process) and an
/// adopted lane has no spawn baseline for a device delta (card 27fe9f8b).
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub struct EngineMemory {
    #[serde(rename = "memory_breakdown")]
    pub per_buffer: Vec<BufferUse>,
}

impl EngineMemory {
    /// `None` when the engine predates the field (channel unavailable) or it does not parse.
    pub fn from_props(props: &serde_json::Value) -> Option<Self> {
        <Self as serde::Deserialize>::deserialize(props).ok()
    }

    /// The bytes BEYOND the weights on accelerators: KV cache + compute buffers on every buffer
    /// type that is not host memory. What the device delta measures on a discrete GPU.
    pub fn accelerator_beyond_weights(&self) -> u64 {
        self.per_buffer
            .iter()
            .filter(|b| !is_host_backend(&b.buffer_type))
            .map(|b| b.context_bytes + b.compute_bytes)
            .sum()
    }

    /// The KV (context) bytes alone on accelerators, compute buffers excluded.
    pub fn accelerator_context(&self) -> u64 {
        self.per_buffer
            .iter()
            .filter(|b| !is_host_backend(&b.buffer_type))
            .map(|b| b.context_bytes)
            .sum()
    }
}

/// The lane's KV on the device and the tokens it was allocated for, by the engine's own account:
/// the one per-token reading whose subject is this lane. A device delta also holds every other
/// tenant of the GPU and the engine's unreported overhead, and divided by tokens it charged them
/// to each served token (the 5090, build 6148, 2026-10-11: 85.8 KB/token by device delta, 46.4 KB
/// by this engine's own context bytes; card 03cdeee3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EngineContext {
    /// KV (context) bytes on accelerator buffers.
    pub context_bytes: u64,
    /// KV plus compute buffers on accelerators: everything the engine says it holds beyond weights.
    pub beyond_weights: u64,
    pub slots: u32,
    /// Total physical token capacity; unified caches do not multiply this by slots.
    pub allocated_tokens: u64,
    /// Maximum context for one sequence, independently of total physical capacity.
    pub n_ctx_per_slot: u32,
}

/// What an answering engine's `/props` says about its context. Three answers, because only the
/// first two have a fallback (Codex on #4961): an engine that predates the field is measured by
/// the device delta, but one whose breakdown or slot geometry is present and unusable is no
/// reading at all. Feeding that to the delta would write the tenant-charged rate back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EngineContextReading {
    Read(EngineContext),
    /// A well-formed props document with no `memory_breakdown`: an engine older than fork #25.
    Absent,
    /// Not a props document (null, an error envelope), or a breakdown or slot geometry that
    /// does not parse, overflows, or is zero.
    Invalid,
}

impl EngineContextReading {
    pub fn of(props: &serde_json::Value) -> Self {
        // Only a WELL-FORMED props document can be an engine that predates the field: every
        // llama-server answers `/props` with its slot geometry. A `null`, an error envelope
        // (`{"error": …}`), or a geometry that is missing, null or zero is not an old engine,
        // and a missing breakdown there is no reading (Codex on #4961). The same parse decides
        // here and in `from_props`, so the two cannot disagree about what a geometry is.
        if slot_geometry(props)
            .and_then(|(slots, window)| allocated_capacity(props, slots, window))
            .is_none()
        {
            return Self::Invalid;
        }
        if props.get("memory_breakdown").is_none() {
            return Self::Absent;
        }
        EngineContext::from_props(props).map_or(Self::Invalid, Self::Read)
    }
}

impl EngineContext {
    /// `None` when the engine predates `memory_breakdown`, or reports no slots, no context, or
    /// no KV on an accelerator. [`EngineContextReading::of`] tells those apart.
    pub fn from_props(props: &serde_json::Value) -> Option<Self> {
        let memory = EngineMemory::from_props(props)?;
        let (slots, n_ctx_per_slot) = slot_geometry(props)?;
        let allocated_tokens = allocated_capacity(props, slots, n_ctx_per_slot)?;
        let context_bytes = memory.accelerator_context();
        (context_bytes > 0).then(|| Self {
            context_bytes,
            beyond_weights: memory.accelerator_beyond_weights(),
            slots,
            allocated_tokens,
            n_ctx_per_slot,
        })
    }
}

/// The KV geometry OUR fork reports on `/props` (`context_geometry`): the contract every node's
/// engine keeps, so nothing here infers a pool from upstream fields. `allocated_tokens` is
/// `llama_n_ctx`: the ONE shared pool under `--kv-unified`, the sum of the slots without it.
/// `n_ctx` x slots is never the pool: under a unified cache the server caps each slot's `n_ctx`
/// at the trained window (a 65,536 pool read 32,768 on the IntelMac, 2026-11-03).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContextGeometry {
    pub allocated_tokens: u64,
    pub max_tokens_per_sequence: u64,
    pub sequence_capacity: u64,
    pub holding: KvHolding,
}

/// How an engine holds its minds' KV: what a window grant divides.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KvHolding {
    /// One context the minds occupy together (llama-server's slots or unified pool): their grants
    /// share `allocated_tokens`.
    Shared,
    /// Each mind holds her own block of `max_tokens_per_sequence` (the in-process Core: one mind on
    /// it at a time, every other mind's KV in her own mapped file, a switch a pointer). No mind's
    /// window is taken from another's: each may be granted up to the per-sequence limit, and what
    /// holding it costs is her block's memory, which the block layer pages (the M5, 2026-11-25: five
    /// files of 1.47 GiB each, every one sized for the full 262,144 tokens, while the grants divided
    /// one stream's 262,144 among the minds and served them 18,898 to 35,238).
    PerMind,
}

impl ContextGeometry {
    /// The whole pool, in the grants' token width; `None` past it.
    pub fn pool_tokens(&self) -> Option<u32> {
        u32::try_from(self.allocated_tokens).ok()
    }

    /// The most ONE sequence may hold, as the engine reports it: one slot under fixed slots, the
    /// pool under a shared one. The one limit a mind's grant reads (CONTINUUM-ENGINE.md, serving engine: admission (4.8)), never
    /// a launch-time division read off argv. `None` past the grants' token width.
    pub fn sequence_tokens(&self) -> Option<u32> {
        u32::try_from(self.max_tokens_per_sequence).ok()
    }

    /// `None` when the engine reports no geometry (not our fork) or one that does not hold
    /// together: zero tokens, no sequence, or one sequence allowed more than the pool.
    pub fn from_props(props: &serde_json::Value) -> Option<Self> {
        let geometry = props.get("context_geometry")?;
        let read = |field: &str| geometry.get(field)?.as_u64();
        let reported = Self {
            allocated_tokens: read("allocated_tokens")?,
            max_tokens_per_sequence: read("max_tokens_per_sequence")?,
            sequence_capacity: read("sequence_capacity")?,
            holding: KvHolding::Shared,
        };
        (reported.allocated_tokens > 0
            && reported.sequence_capacity > 0
            && reported.max_tokens_per_sequence <= reported.allocated_tokens)
            .then_some(reported)
    }
}

/// The pool, when the fork's geometry agrees with the slot geometry `/props` reports beside it:
/// the same sequences, and a slot window within one sequence's limit. Within, not equal: the
/// server caps a slot's `n_ctx` at the trained window, below the per-sequence limit whenever the
/// pool is larger (IntelMac 2026-11-03: n_ctx 32,768 beside 65,536; Cormac on #5722).
fn allocated_capacity(props: &serde_json::Value, slots: u32, n_ctx_per_slot: u32) -> Option<u64> {
    let geometry = ContextGeometry::from_props(props)?;
    (geometry.sequence_capacity == u64::from(slots)
        && u64::from(n_ctx_per_slot) <= geometry.max_tokens_per_sequence)
        .then_some(geometry.allocated_tokens)
}

/// The slot geometry an engine reports on `/props`: `total_slots` and each slot's `n_ctx`, both
/// present, in range and nonzero. `None` otherwise. ONE parse, shared by the reading and by
/// the legacy test, so "a valid props document" means one thing.
fn slot_geometry(props: &serde_json::Value) -> Option<(u32, u32)> {
    let slots = u32::try_from(props.get("total_slots")?.as_u64()?).ok()?;
    let n_ctx = u32::try_from(
        props
            .pointer("/default_generation_settings/n_ctx")?
            .as_u64()?,
    )
    .ok()?;
    (slots > 0 && n_ctx > 0).then_some((slots, n_ctx))
}

fn is_host_backend(name: &str) -> bool {
    let n = name.trim();
    n.starts_with("CPU") || n.contains("_Host") || n.starts_with("BLAS")
}

/// A backend whose memory is a GPU's: the ones llama.cpp names for the devices we place lanes
/// on. Any other non-host name decides nothing (`observed_placement` fails closed on it).
fn is_gpu_backend(name: &str) -> bool {
    let n = name.trim();
    [
        "Metal", "MTL", "CUDA", "Vulkan", "ROCm", "HIP", "SYCL", "OpenCL",
    ]
    .iter()
    .any(|gpu| n.starts_with(gpu))
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: the channel's three answers — a GPU-resident model
    // (accelerator bytes = the Metal/CUDA buffers, host mapped bytes excluded),
    // a CPU-fallback model (accelerator bytes 0 though total is large), and an
    // engine without the field (None — channel unavailable, never "CPU").
    // what this catches: the lane's footprint read from the engine's own report — KV + compute
    // on accelerator buffers only (CUDA_Host is pinned RAM, CPU_Mapped holds mapped weights) —
    // and an engine without the field reading as unavailable, never as zero bytes.
    // Numbers: the 1.5B Q4_K_M at -c 4096 -np 2 on the 5090 (fork #25).
    #[test]
    fn engine_memory_counts_kv_and_compute_on_accelerators_only() {
        let props = serde_json::json!({"memory_breakdown": [
            {"buffer_type": "CUDA_Host", "model_bytes": 0u64, "context_bytes": 0u64, "compute_bytes": 8400928u64},
            {"buffer_type": "CPU_Mapped", "model_bytes": 191439360u64, "context_bytes": 0u64, "compute_bytes": 0u64},
            {"buffer_type": "CUDA0", "model_bytes": 980104704u64, "context_bytes": 117440512u64, "compute_bytes": 66594944u64}
        ]});
        let m = EngineMemory::from_props(&props).expect("parses");
        assert_eq!(m.accelerator_beyond_weights(), 117440512 + 66594944);
        assert!(
            EngineMemory::from_props(&serde_json::json!({"model_weight_buffers": []})).is_none()
        );
        // and the per-token subject is the engine's KV over the tokens it holds (-np 2 → 2 × 2,048),
        // never compute or pinned host memory (card 03cdeee3)
        let mut with_slots = props.clone();
        with_slots["total_slots"] = 2.into();
        with_slots["default_generation_settings"] = serde_json::json!({"n_ctx": 2048});
        with_slots["context_geometry"] = serde_json::json!({
            "allocated_tokens": 4096, "max_tokens_per_sequence": 2048, "sequence_capacity": 2
        });
        let ctx = EngineContext::from_props(&with_slots).expect("reads");
        assert_eq!(
            (ctx.context_bytes, ctx.slots, ctx.n_ctx_per_slot),
            (117440512, 2, 2048)
        );
        assert_eq!(ctx.beyond_weights, 117440512 + 66594944);
        assert_eq!(ctx.allocated_tokens, 4096);
        assert_eq!(
            EngineContextReading::of(&with_slots),
            EngineContextReading::Read(ctx)
        );
        // A unified cache's per-sequence limit is not independent storage per slot.
        let mut unified = with_slots.clone();
        unified["context_geometry"] = serde_json::json!({
            "allocated_tokens": 2048, "max_tokens_per_sequence": 2048, "sequence_capacity": 2
        });
        assert_eq!(
            EngineContext::from_props(&unified)
                .expect("unified receipt")
                .allocated_tokens,
            2048
        );
        // a pool larger than the trained window: the slot's n_ctx is capped below the
        // per-sequence limit, and the reading still stands (the IntelMac's 65,536 / 32,768)
        let mut capped = with_slots.clone();
        capped["default_generation_settings"] = serde_json::json!({"n_ctx": 32_768});
        capped["context_geometry"] = serde_json::json!({
            "allocated_tokens": 65_536, "max_tokens_per_sequence": 65_536, "sequence_capacity": 2
        });
        assert_eq!(
            EngineContext::from_props(&capped)
                .expect("capped slot window")
                .allocated_tokens,
            65_536
        );
        for invalid in [
            serde_json::Value::Null,
            serde_json::json!({"allocated_tokens": 0, "max_tokens_per_sequence": 2048, "sequence_capacity": 2}),
            serde_json::json!({"allocated_tokens": 2048, "max_tokens_per_sequence": 2048, "sequence_capacity": 3}),
            // a slot window past one sequence's limit is not this engine's geometry
            serde_json::json!({"allocated_tokens": 2048, "max_tokens_per_sequence": 1024, "sequence_capacity": 2}),
        ] {
            unified["context_geometry"] = invalid;
            assert_eq!(
                EngineContextReading::of(&unified),
                EngineContextReading::Invalid
            );
            let mut no_breakdown = unified.clone();
            no_breakdown
                .as_object_mut()
                .expect("props fixture")
                .remove("memory_breakdown");
            assert_eq!(
                EngineContextReading::of(&no_breakdown),
                EngineContextReading::Invalid
            );
        }
        // present but unusable is no reading, never the legacy fallback (Codex on #4961)
        assert_eq!(
            EngineContextReading::of(&props),
            EngineContextReading::Invalid,
            "no slot geometry"
        );
        let mut zero_slots = with_slots.clone();
        zero_slots["total_slots"] = 0.into();
        assert_eq!(
            EngineContextReading::of(&zero_slots),
            EngineContextReading::Invalid
        );
        let mut overflow = with_slots.clone();
        overflow["default_generation_settings"]["n_ctx"] = (u64::from(u32::MAX) + 1).into();
        assert_eq!(
            EngineContextReading::of(&overflow),
            EngineContextReading::Invalid
        );
        let mut malformed = with_slots.clone();
        malformed["memory_breakdown"] = "not a list".into();
        assert_eq!(
            EngineContextReading::of(&malformed),
            EngineContextReading::Invalid
        );
        // an engine without our fork's geometry is no reading at all, never a legacy engine to
        // guess a pool for (2026-11-03: every node runs our fork)
        assert_eq!(
            EngineContextReading::of(
                &serde_json::json!({"total_slots": 1, "default_generation_settings": {"n_ctx": 4096}})
            ),
            EngineContextReading::Invalid
        );
        // and what is not a props document at all is no reading, never a legacy engine
        assert_eq!(
            EngineContextReading::of(&serde_json::Value::Null),
            EngineContextReading::Invalid,
            "null"
        );
        assert_eq!(
            EngineContextReading::of(
                &serde_json::json!({"error": {"code": 503, "message": "Loading model", "type": "unavailable_error"}})
            ),
            EngineContextReading::Invalid,
            "an error envelope"
        );
        assert_eq!(
            EngineContextReading::of(
                &serde_json::json!({"total_slots": 1, "default_generation_settings": null})
            ),
            EngineContextReading::Invalid,
            "a null geometry is not a legacy engine"
        );
    }

    #[test]
    fn residency_reads_allocation_and_absence_honestly() {
        let gpu = serde_json::json!({"model_weight_buffers": [
            {"backend": "CPU_Mapped", "size_bytes": 377487360u64},
            {"backend": "CUDA0", "size_bytes": 15_000_000_000u64},
            {"backend": "CUDA_Host", "size_bytes": 1024u64}
        ]});
        let r = WeightResidency::from_props(&gpu).unwrap();
        assert_eq!(r.accelerator_bytes(), 15_000_000_000);
        assert_eq!(r.total_bytes(), 15_000_000_000 + 377487360 + 1024);
        let cpu = serde_json::json!({"model_weight_buffers": [
            {"backend": "CPU_Mapped", "size_bytes": 4_034_000_000u64},
            {"backend": "BLAS", "size_bytes": 0u64}
        ]});
        assert_eq!(
            WeightResidency::from_props(&cpu)
                .unwrap()
                .accelerator_bytes(),
            0
        );
        let old = serde_json::json!({"default_generation_settings": {"n_ctx": 4096}});
        assert_eq!(WeightResidency::from_props(&old), None);
        let metal = serde_json::json!({"model_weight_buffers": [
            {"backend": "Metal", "size_bytes": 4_700_000_000u64},
            {"backend": "CPU_Mapped", "size_bytes": 292_000_000u64}
        ]});
        let m = WeightResidency::from_props(&metal).unwrap();
        assert_eq!(m.accelerator_bytes(), 4_700_000_000);
        assert_eq!(m.summary(), "Metal=4.70GB CPU_Mapped=0.29GB");
    }

    // what this catches (card 22aa3379): a kept lane's placement read wrong from its engine's
    // own account. All host bytes is Cpu (IntelMac 2026-10-22: CPU_Mapped 980 MB); weights on a
    // known GPU are Gpu even beside a host staging buffer; an unknown accelerator name, no
    // bytes, or no field at all decide nothing.
    #[test]
    fn a_lane_placement_is_read_from_where_its_weights_live() {
        use crate::inference::llama_server::LanePlacement;
        let r = |pairs: &[(&str, u64)]| WeightResidency {
            per_backend: pairs.iter().map(|(n, b)| (n.to_string(), *b)).collect(),
        };
        assert_eq!(
            r(&[("CPU_Mapped", 980_097_536)]).observed_placement(),
            Some(LanePlacement::Cpu)
        );
        assert_eq!(
            r(&[("CPU", 1), ("CPU_REPACK", 2)]).observed_placement(),
            Some(LanePlacement::Cpu)
        );
        assert_eq!(
            r(&[("Metal", 4_700_000_000), ("CPU_Mapped", 300_000_000)]).observed_placement(),
            Some(LanePlacement::Gpu)
        );
        assert_eq!(
            r(&[("CUDA0", 9_000_000_000), ("CUDA_Host", 1_000)]).observed_placement(),
            Some(LanePlacement::Gpu)
        );
        assert_eq!(
            r(&[("RPC[10.0.0.2]", 1_000), ("CPU_Mapped", 1_000)]).observed_placement(),
            None,
            "an unknown accelerator decides nothing"
        );
        assert_eq!(
            r(&[("Metal", 1_000), ("RPC[x]", 1_000)]).observed_placement(),
            None,
            "mixed with an unknown accelerator decides nothing"
        );
        assert_eq!(
            r(&[("CPU_Mapped", 0)]).observed_placement(),
            None,
            "no bytes"
        );
        assert_eq!(
            WeightResidency::from_props(&serde_json::json!({}))
                .and_then(|w| w.observed_placement()),
            None,
            "no field"
        );
    }
}
