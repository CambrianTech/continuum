//! `NvidiaMonitor` — `GpuMonitor` impl for NVIDIA hosts (CUDA and
//! NVIDIA-on-Vulkan).
//!
//! This is the live-scanning sibling of `detect_cuda()` in
//! `memory_manager.rs`: where that captures a STATIC total at boot, this
//! re-samples free / utilization / thermals every tick — the signal that
//! lets the resource governor SEE a game or a second process grabbing our
//! VRAM headroom (the whole point of the net-of-external ceiling in
//! `GpuCapacitySource`).
//!
//! ## Why subprocess (`nvidia-smi`), not NVML FFI
//!
//! The crate deliberately has no `nvml-wrapper` / `cudarc` dependency —
//! `detect_cuda()` already shells out to `nvidia-smi`, and the live
//! monitor stays on the SAME mechanism so there is one NVIDIA code path,
//! no new untestable FFI surface, and parity with the detection that
//! decided this host was CUDA in the first place. `nvidia-smi` at ~1Hz is
//! more expensive per call than NVML's in-process query, but the cost is a
//! short-lived child process awaited off the reactor (`tokio::process`),
//! never a blocked thread, and the governor's cadence is seconds, not
//! milliseconds. If a future slice wants 10Hz cheap sampling, NVML behind
//! the same trait is the drop-in — the policy never sees the difference.
//!
//! ## Signals
//!
//! - `total_bytes` → `memory.total` (confirmed live each tick; NVIDIA VRAM
//!   total is fixed, but reading it costs nothing extra in the same query
//!   and guards against a driver reporting a changed budget).
//! - `free_bytes` → `memory.free`. The load-bearing signal: system-wide
//!   free VRAM on the device, so another process eating headroom shows up.
//! - `process_bytes` → WDDM local-segment usage, or summed compute-apps bytes whose `pid`
//!   matches THIS process. Distinguishes "we are tight" from "the box is
//!   tight" so the governor can spill our own slots vs back off globally.
//! - `utilization` / `temperature_c` / `power_watts` → the matching
//!   `nvidia-smi` query columns, parsed defensively ("[N/A]" → None/0.0 so
//!   a GPU that doesn't expose a sensor never poisons the pressure signal).
//!
//! There is deliberately NO fabricated fallback: if `nvidia-smi` is absent
//! or unparseable at construction, `new()` returns `None` and the caller
//! fails loud by name — it must never substitute a stale or invented
//! number (that stale-`free`-that-never-drops bug is exactly what the whole
//! live-monitor layer exists to kill).

use crate::gpu::device_probe::{GpuDeviceProbe, GpuSample, MonitoredGpu};
use async_trait::async_trait;
use continuum_host::nvidia_memory::{DriverModel, ProcessMemory, ProcessReading};
use std::sync::Arc;

// Cadence is the base's (`device_probe::DEFAULT_TICK`, 1Hz) and this backend
// accepts it: 1Hz keeps parity with `nvidia-smi -l 1` and is the practical floor
// for a subprocess query — faster ticks just multiply child-process churn for no
// extra signal, since the driver's counters don't update meaningfully faster under
// normal load. Nothing NVIDIA-specific to override.

/// One parsed `--query-gpu` CSV row. Purely NVIDIA's wire shape; `None` fields
/// mean the GPU didn't expose that sensor (datacenter cards without a power cap
/// report `[N/A]`). Converted to the backend-neutral [`GpuSample`] in `sample()`.
struct SmiReading {
    free_bytes: u64,
    total_bytes: u64,
    /// GPU busy fraction; `None` when nvidia-smi gave no number (unknown, never idle).
    utilization: Option<f32>,
    temperature_c: Option<f32>,
    power_watts: Option<f32>,
}

/// The NVIDIA-SPECIFIC half of GPU monitoring, and nothing else: the device name
/// and total confirmed once at construction, plus how to ask `nvidia-smi`.
///
/// Everything that used to sit beside it here — the atomics, the last-good
/// retention, the sensor sentinel encoding, pressure derivation, the tick — was
/// identical to the Metal backend's copy and now lives once in
/// [`MonitoredGpu`](crate::gpu::device_probe::MonitoredGpu).
pub struct NvidiaProbe {
    process_memory: ProcessMemory,
    device_name: String,
    total_bytes: u64,
}

/// An NVIDIA device under the shared monitoring machinery.
pub type NvidiaMonitor = MonitoredGpu<NvidiaProbe>;

fn driver_model() -> Option<DriverModel> {
    let driver = crate::system_resources::bounded_command::probe(
        "nvidia-smi",
        &["--query-gpu=driver_model.current", "--format=csv,noheader"],
        NVIDIA_PROBE_TIMEOUT,
    );
    match driver.stdout_if_ok()?.lines().next()?.trim() {
        "WDDM" => Some(DriverModel::Display),
        "TCC" => Some(DriverModel::Compute),
        _ => None,
    }
}

impl NvidiaProbe {
    /// Probe for an NVIDIA device. `None` when `nvidia-smi` is absent or its
    /// output doesn't parse — i.e. this is not an NVIDIA host. That is a fail-loud
    /// capability gap for the caller, NOT a cue to substitute a CPU monitor or a
    /// fabricated number.
    ///
    /// One synchronous probe here so a non-NVIDIA host returns `None` immediately
    /// rather than spawning a daemon that can never sample; every refresh after is
    /// async.
    pub fn detect() -> Option<Self> {
        let (device_name, reading) = probe_blocking()?;
        Some(Self {
            process_memory: ProcessMemory::detect(&device_name, driver_model),
            device_name,
            total_bytes: reading.total_bytes,
        })
    }
}

// `new()` is None without `nvidia-smi`, so it is safe to ask on every host; Metal is asked first on a Mac.
inventory::submit! {
    crate::gpu::monitor::GpuBackendFactory {
        preference: 1,
        name: "nvidia",
        monitor: || NvidiaMonitor::new().map(|m| m as Arc<dyn crate::gpu::monitor::GpuMonitor>),
    }
}

impl NvidiaMonitor {
    /// Detect an NVIDIA device and put it under the shared monitor.
    pub fn new() -> Option<Arc<Self>> {
        NvidiaProbe::detect().map(MonitoredGpu::spawn)
    }
}

#[async_trait]
impl GpuDeviceProbe for NvidiaProbe {
    fn platform(&self) -> &'static str {
        "cuda"
    }

    fn daemon_name(&self) -> &'static str {
        "nvidia-gpu"
    }

    fn device_name(&self) -> &str {
        &self.device_name
    }

    fn total_bytes(&self) -> u64 {
        self.total_bytes
    }

    /// Two `nvidia-smi` child processes, awaited off the reactor
    /// (`tokio::process`), so this never blocks a runtime thread.
    ///
    /// The two queries fail INDEPENDENTLY, and the `GpuSample` shape carries that
    /// faithfully: a `--query-gpu` hiccup leaves `free`/`utilization`/thermals
    /// `None` while a successful process-local reading still reports
    /// `process_bytes`. Neither failure invents a value — the base keeps whatever
    /// it last measured for the terms that went missing.
    async fn sample(&self) -> GpuSample {
        let gpu = query_gpu().await;
        GpuSample {
            free_bytes: gpu.as_ref().map(|r| r.free_bytes),
            process_bytes: match self.process_memory.reading() {
                ProcessReading::Host(bytes) => bytes,
                ProcessReading::ComputeTable => query_process_bytes().await,
            },
            utilization: gpu.as_ref().and_then(|r| r.utilization),
            temperature_c: gpu.as_ref().and_then(|r| r.temperature_c),
            power_watts: gpu.as_ref().and_then(|r| r.power_watts),
        }
    }
}

// ─── NVIDIA-SPECIFIC parsing — unit-tested without a GPU ───────────────
//
// Pressure derivation and the None-vs-0 sensor encoding used to live here too,
// in a copy that existed identically in the Metal backend. Both are LOGIC, not
// eccentricity — one device's `[N/A]` means what another's missing syscall means —
// so they moved to `device_probe::MonitoredGpu`, which now owns them for CUDA,
// Metal, and the Vulkan/MLX adapters to come. What remains below is the genuinely
// NVIDIA part: the shape of `nvidia-smi`'s CSV.

/// Parse one `--query-gpu` CSV line:
/// `memory.free, memory.total, utilization.gpu, temperature.gpu, power.draw`
/// in `csv,noheader,nounits` form (MiB, MiB, %, °C, W). Non-numeric cells
/// (`[N/A]`, `[Not Supported]`) parse to `None` for the optional sensors;
/// the two memory columns are required (return `None` for the whole line if
/// either is missing — a reading with no memory total is useless).
fn parse_gpu_csv_line(line: &str) -> Option<SmiReading> {
    let cols: Vec<&str> = line.split(',').map(|c| c.trim()).collect();
    if cols.len() < 5 {
        return None;
    }
    let mib_to_bytes = |s: &str| -> Option<u64> { s.parse::<u64>().ok().map(|m| m * 1024 * 1024) };
    let free_bytes = mib_to_bytes(cols[0])?;
    let total_bytes = mib_to_bytes(cols[1])?;
    let utilization = cols[2]
        .parse::<f32>()
        .ok()
        .map(|p| p / 100.0);
    let temperature_c = cols[3].parse::<f32>().ok();
    let power_watts = cols[4].parse::<f32>().ok();
    Some(SmiReading {
        free_bytes,
        total_bytes,
        utilization,
        temperature_c,
        power_watts,
    })
}

/// Sum the VRAM of this process's listed contexts. An absent PID in a successful
/// listing holds zero. WDDM may list a live PID with unreadable memory for one or
/// more contexts, in which case the process total is unknown.
fn sum_process_bytes_for_pid(stdout: &str, our_pid: u32) -> Option<u64> {
    let mut total_mib = 0u64;
    for line in stdout.lines().filter(|line| !line.trim().is_empty()) {
        let (pid, memory) = line.split_once(',')?;
        if pid.trim().parse::<u32>().ok()? == our_pid {
            total_mib = total_mib.checked_add(memory.trim().parse().ok()?)?;
        }
    }
    total_mib.checked_mul(1024 * 1024)
}

// ─── subprocess shells (the only impure surface) ───────────────────────

/// Upper bound on any `nvidia-smi` invocation from this monitor (#3733's class).
///
/// Matches `gpu::memory_manager::GPU_PROBE_TIMEOUT` and #3719's serving probe
/// deliberately: one number for "how long may a driver query take before we
/// stop waiting on it", so a host that is slow in one place is not judged by
/// three different clocks. Long enough for a cold driver query on a loaded box,
/// short enough that a wedged one does not look like a hang.
const NVIDIA_PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

const QUERY_GPU_ARGS: [&str; 2] = [
    "--query-gpu=memory.free,memory.total,utilization.gpu,temperature.gpu,power.draw",
    "--format=csv,noheader,nounits",
];

/// Synchronous one-shot probe used at construction. Mirrors
/// `detect_cuda()`'s blocking `std::process::Command` shape so `new()` can
/// decide "is this an NVIDIA host" before committing a daemon task.
fn probe_blocking() -> Option<(String, SmiReading)> {
    // BOUNDED (#3733's class, second pass). This runs from `NvidiaMonitor::new`
    // → `gpu::monitor::detect()`, which the module CONSTRUCTION path reaches —
    // so an unbounded wait here does not degrade GPU telemetry, it stalls boot
    // before the IPC socket exists, exactly as the unbounded `detect_cuda`
    // probe did. #3733 bounded that one call and left these; a hung nvidia-smi
    // is ordinary on Windows (driver mid-recovery, a WDDM/TCC transition,
    // another process holding the driver, an ECC query on a busy card), and
    // BigMama measured a 209 s serving constructor on a CUDA host.
    //
    // A probe that cannot answer is NOT a host without a GPU — but at this seam
    // both mean "do not commit a daemon task", so both return None. The probe!
    // is what keeps them distinguishable to a reader of the boot log.
    let probed = crate::system_resources::bounded_command::probe(
        "nvidia-smi",
        &QUERY_GPU_ARGS,
        NVIDIA_PROBE_TIMEOUT,
    );
    continuum_base::probe!(
        class = "boot.gpu_detect",
        backend = "nvidia",
        stage = "monitor_probe",
        outcome = probed.outcome(),
        "NvidiaMonitor construction probe (bounded; an unbounded one stalls boot)"
    );
    let stdout = probed.stdout_if_ok()?;
    let line = stdout.lines().next()?;
    let sample = parse_gpu_csv_line(line)?;

    // Device name via a separate column query (kept out of the numeric
    // line so a name with a comma can't shift the CSV columns).
    let named = crate::system_resources::bounded_command::probe(
        "nvidia-smi",
        &["--query-gpu=name", "--format=csv,noheader"],
        NVIDIA_PROBE_TIMEOUT,
    );
    let name = named
        .stdout_if_ok()
        .and_then(|s| s.lines().next().map(|l| l.trim().to_string()))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "NVIDIA GPU".to_string()); // unwrap_or_else: the card answered numbers but not its name — a nameless GPU still serves

    Some((name, sample))
}

/// Async per-tick GPU query (off the reactor — never blocks a runtime
/// thread). `None` on any failure so the tick keeps the last-good atomics.
async fn query_gpu() -> Option<SmiReading> {
    // BOUNDED: this is a per-TICK query, so an unbounded await does not stall
    // boot — it parks the monitor task forever on the first hang and the
    // atomics silently freeze at their last-good values. Stale telemetry that
    // reports itself as current is the more expensive failure here, because the
    // scheduler keeps placing lanes against numbers that stopped moving.
    // `tokio::time::timeout` is the right tool INSIDE the runtime; the
    // construction probe above is blocking and uses the sync helper instead.
    let out = tokio::time::timeout(
        NVIDIA_PROBE_TIMEOUT,
        tokio::process::Command::new("nvidia-smi")
            .args(QUERY_GPU_ARGS)
            .output(),
    )
    .await
    .ok()? // timeout elapsed: keep the last-good atomics, same contract as any other failure
    .ok()?;
    if !out.status.success() {
        return None;
    }
    let stdout = String::from_utf8(out.stdout).ok()?;
    parse_gpu_csv_line(stdout.lines().next()?)
}

/// What this node's NVIDIA stack answers when a prebuilt artifact asks whether it can run here.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CompatibilityReport {
    /// `nvidia-smi`'s banner, which names the CUDA version the driver supports.
    pub banner: Option<String>,
    /// Every GPU's compute capability, one CSV line each.
    pub compute_caps: Option<String>,
}

/// Ask `nvidia-smi` what a CUDA artifact needs to know. A field is `None` when the tool is
/// missing, fails, or outlives the probe bound; the consumer parses and refuses on `None`.
pub async fn compatibility_report() -> CompatibilityReport {
    CompatibilityReport {
        banner: smi_stdout(&[]).await,
        compute_caps: smi_stdout(&["--query-gpu=compute_cap", "--format=csv,noheader"]).await,
    }
}

async fn smi_stdout(args: &[&str]) -> Option<String> {
    let out = tokio::time::timeout(NVIDIA_PROBE_TIMEOUT, tokio::process::Command::new("nvidia-smi").args(args).output())
        .await
        .ok()?
        .ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Async per-tick process-VRAM query. Sums compute-apps owned by our PID.
async fn query_process_bytes() -> Option<u64> {
    // BOUNDED for the same reason as `query_gpu` above: a per-tick await with
    // no ceiling parks the task on the first hang and freezes the reading.
    let out = tokio::time::timeout(
        NVIDIA_PROBE_TIMEOUT,
        tokio::process::Command::new("nvidia-smi")
            .args([
                "--query-compute-apps=pid,used_memory",
                "--format=csv,noheader,nounits",
            ])
            .output(),
    )
    .await
    .ok()? // timeout elapsed: no reading this tick, last-good stands
    .ok()?;
    if !out.status.success() {
        return None;
    }
    let stdout = String::from_utf8(out.stdout).ok()?;
    sum_process_bytes_for_pid(&stdout, std::process::id())
}

// ─── Tests ─────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    /// What this catches: the CSV parser mis-mapping columns, dropping the
    /// MiB→bytes conversion, or not tolerating `[N/A]` optional sensors.
    /// This is the load-bearing parse — a column shift would feed the
    /// governor wrong free VRAM (the whole reason this monitor exists).
    #[test]
    fn parses_a_well_formed_gpu_csv_line() {
        // memory.free, memory.total, util%, temp°C, power W
        let s = parse_gpu_csv_line("8192, 24564, 37, 52, 210.5").expect("parses");
        assert_eq!(s.free_bytes, 8192 * 1024 * 1024);
        assert_eq!(s.total_bytes, 24564 * 1024 * 1024);
        assert!(s.utilization.is_some_and(|u| (u - 0.37).abs() < 1e-6), "util 37% → 0.37");
        assert_eq!(s.temperature_c, Some(52.0));
        assert_eq!(s.power_watts, Some(210.5));
    }

    /// What this catches: a GPU that reports `[N/A]` for power/temp (common
    /// on datacenter cards / VMs) poisoning the signal. Memory must still
    /// parse; the optional sensors must degrade to None, not 0-that-looks-real.
    #[test]
    fn tolerates_na_optional_sensors_but_requires_memory() {
        let s = parse_gpu_csv_line("1000, 2000, [N/A], [N/A], [N/A]").expect("parses");
        assert_eq!(s.free_bytes, 1000 * 1024 * 1024);
        assert_eq!(s.total_bytes, 2000 * 1024 * 1024);
        assert_eq!(s.utilization, None, "unparseable util is unknown, never idle");
        assert_eq!(s.temperature_c, None);
        assert_eq!(s.power_watts, None);

        // A line missing the memory columns is useless → whole line rejected.
        assert!(parse_gpu_csv_line("[N/A], [N/A], 0, 0, 0").is_none());
        assert!(parse_gpu_csv_line("only,three,cols").is_none());
    }

    /// What this catches: process-VRAM summing matching the wrong pid, or
    /// failing to sum multiple contexts of our own pid (a process can hold
    /// several CUDA contexts, each a compute-app row).
    #[test]
    fn sums_only_our_pids_compute_apps() {
        let stdout = "111, 100\n222, 250\n111, 50\n333, 999";
        // our pid 111 holds two contexts: 100 + 50 MiB.
        assert_eq!(
            sum_process_bytes_for_pid(stdout, 111),
            Some(150 * 1024 * 1024),
            "should sum both rows for pid 111"
        );
        // a pid with no compute-apps holds nothing (0, not a crash).
        assert_eq!(sum_process_bytes_for_pid(stdout, 999), Some(0));
    }

    #[test]
    fn unreadable_vram_for_a_listed_context_makes_the_process_total_unknown() {
        let stdout = "111, 256\n222, [N/A]\n111, [N/A]\n333, 0";
        assert_eq!(sum_process_bytes_for_pid(stdout, 111), None);
        assert_eq!(sum_process_bytes_for_pid(stdout, 222), None);
        assert_eq!(sum_process_bytes_for_pid(stdout, 333), Some(0));
    }
}
