//! The in-process engine's warnings and errors, as probes (`llama::set_native_log_sink`).
//!
//! The callback (`llama/src/safe/native_log.rs`) drops debug and info and hands warnings and errors
//! to the process's sink, or to stderr when none is installed. None was installed: on the M5 the
//! core's stderr, which launchd writes to `~/.continuum/logs/service.err.log` and nothing rotates,
//! reached 2,028,607,527 bytes (2026-12-12), 95,447 of its newest lines one `init_batch: failed to
//! prepare attention ubatches` repeated by a failing step. Here each kept line is a probe, whose
//! sink is size-capped, and a line repeated back to back is said at its 1st, 2nd, 4th, 8th...
//! occurrence with its count, so a failure loop is visible as a growing count, never a flood.

use std::sync::Mutex;

use llama::NativeLog;

/// The last line said and how many times in a row it came.
static LAST: Mutex<Option<(String, u64)>> = Mutex::new(None);

/// Route the in-process engine's kept lines to probes. Called once at startup, before the engine loads.
pub fn install() {
    if !llama::set_native_log_sink(sink) {
        continuum_base::probe!(class = "engine.native_log_sink", "a native log sink was already installed: this one is not");
    }
}

fn sink(level: NativeLog, text: &str) {
    let repeated = {
        let mut last = match LAST.lock() {
            Ok(last) => last,
            Err(poisoned) => poisoned.into_inner(), // a panic mid-update leaves at worst a wrong count
        };
        match last.as_mut() {
            Some((line, count)) if line == text => {
                *count += 1;
                *count
            }
            _ => {
                *last = Some((text.to_string(), 1));
                1
            }
        }
    };
    if repeated.is_power_of_two() {
        continuum_base::probe!(class = "engine.native_log", level = ?level, repeated, text = %text,
            "the in-process engine said this (repeated: times in a row so far)");
    }
}
