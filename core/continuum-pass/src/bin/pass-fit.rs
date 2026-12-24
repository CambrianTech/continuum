//! The fit's validator, for any machine: every device this node has fits the proof frames, each result is
//! checked against the engine's own bytes (or, for a layout the engine does not read, the reference's), and
//! each device's time per frame is written out.
//!
//! `cargo run --release -p continuum-pass --features test-fixtures,metal --bin pass-fit` (drop `metal` on a node without it)

use std::io::Write;
use std::process::ExitCode;
use std::time::Duration;

use continuum_blocks::fixtures::Pages;
use continuum_blocks::TierKind;
use continuum_pass::fit::proof::{on_every_device, CASES};

/// Frames per case: the first warm the device, the median of the rest is reported.
const RUNS: usize = 60;
const WARM: usize = 10;

fn main() -> std::io::Result<ExitCode> {
    let regions = Pages(TierKind::Unified);
    let mut out = std::io::stdout().lock();
    let mut proven = true;
    for case in &CASES {
        let ([_, _, width, height], [wide, tall]) = (case.crop, case.to);
        writeln!(out, "{}: {width}x{height} to {wide}x{tall}", case.name)?;
        // the reference runs first: what a layout the engine does not read is held to
        let mut reference = None;
        for (device, made) in on_every_device(&regions, case, RUNS) {
            match made {
                Ok(made) => {
                    let mut took: Vec<Duration> = made.ran.iter().skip(WARM).map(|ran| ran.took).collect();
                    took.sort_unstable();
                    let (held_to, whose) = match case.engine {
                        Some(engine) => (engine, "the engine's bytes"),
                        None => (*reference.get_or_insert(made.hash), "the reference's bytes"),
                    };
                    let same = made.hash == held_to;
                    proven &= same;
                    writeln!(out, "  {device:6} median {:>10.3?}  {}{whose}", took[took.len() / 2], if same { "" } else { "NOT " })?;
                }
                Err(unproven) => {
                    proven = false;
                    writeln!(out, "  {device:6} unproven: {unproven}")?;
                }
            }
        }
    }
    Ok(if proven { ExitCode::SUCCESS } else { ExitCode::FAILURE })
}
