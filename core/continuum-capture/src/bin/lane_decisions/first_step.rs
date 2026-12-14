//! What a mind's first decode step after a switch costs beyond her held steps, by her depth, measured on the record
//! (the M5 2026-12-14, persona_switch on the 35B: +4.8 ms at 8k, +12 at 32k, +23 at 64k; live 60 ms at 100-300k and 93
//! past 300k against 26 held). The world prices a switch into a decode step with it, so a policy that switches less pays
//! less, and the recorded steps it replays are her held ones only (a switched step's extra is never counted twice).

use std::collections::HashMap;
use std::num::NonZeroUsize;
use std::time::Duration;

use continuum_persona_engine::persona::PersonaId;
use continuum_sage::decide::Ridge;

/// One recorded decode step that a switch brought her into.
#[derive(Debug, Clone, Copy)]
pub struct Switched {
    pub mind: PersonaId,
    pub depth: f64,
    pub took: f64,
}

/// `extra = a + b x depth`, seconds, fitted by sage's `Ridge` over every switched step against her held median.
pub struct FirstStep {
    ridge: Ridge<2, 1>,
    mean_depth: f64,
    samples: usize,
}

impl FirstStep {
    /// `None` when the record holds no switched step of a mind with held steps to price it against.
    pub fn fit(switched: &[Switched], held: &HashMap<PersonaId, f64>) -> Option<Self> {
        let extras: Vec<(f64, f64)> = switched.iter().filter_map(|s| held.get(&s.mind).map(|her| (s.depth, s.took - her))).collect();
        let memory = NonZeroUsize::new(extras.len())?;
        let mean_depth = extras.iter().map(|(depth, _)| depth).sum::<f64>() / extras.len() as f64;
        let scale = if mean_depth > 0.0 { mean_depth } else { 1.0 }; // a record of depth-zero steps fits the intercept alone
        let mut ridge = Ridge::new(memory);
        for (depth, extra) in &extras {
            if let Err(refused) = ridge.observe(&[1.0, depth / scale], &[*extra]) {
                println!("  first step: ridge refused a switched step: {refused:?}");
            }
        }
        Some(Self { ridge, mean_depth: scale, samples: extras.len() })
    }

    /// Her first step's extra at `depth`, never below zero (a switched step faster than her median is noise, not a gain).
    pub fn at(&self, depth: u64) -> Duration {
        Duration::from_secs_f64(self.ridge.predict(&[1.0, depth as f64 / self.mean_depth]).mean[0].max(0.0))
    }

    pub fn describe(&self) -> String {
        let ms = |depth: u64| self.at(depth).as_secs_f64() * 1e3;
        format!("{} switched decode steps: +{:.1} ms at 8k, +{:.1} at 64k, +{:.1} at 300k beyond her held step", self.samples, ms(8_192), ms(65_536), ms(300_000))
    }
}
