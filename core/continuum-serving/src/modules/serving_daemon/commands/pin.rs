//! `serving/pin` — FORCE this host to serve a specific base model (the hard pin).
//! The "future verb" [`serving/load`](super::load) names: promote/demote, made
//! explicit. Where `serving/load` only PERMITS (lifts an OFF pin and lets the
//! autonomic planner decide), `serving/pin` FORCES — it intersects the planner's
//! candidate set to exactly the named model, so the next reconcile swaps the live
//! `llama-server` to it. [`serving/unpin`](super::unpin) releases it back to
//! autonomic best-fit.
//!
//! ## Fail loud, never fall back
//!
//! The pin is fit-gated BEFORE it is set, so a force-serve that can't run is
//! refused at the call, never silently downgraded to a different model:
//!
//! - Unknown model id ⇒ [`CommandError::NotFound`].
//! - In the catalog but not downloaded (no GGUF on disk) ⇒ [`CommandError::Denied`]
//!   naming the fix (download it first).
//! - On disk but won't fit a serving lane in the current budget ⇒
//!   [`CommandError::Denied`] naming the shortfall (needs ~XGB, host has ~YGB).
//!
//! Only a model that fits a lane at pin time is ever pinned. Budget can still
//! shift under a live pin (a game grabs VRAM); the daemon's plan then degrades
//! honestly (`fits_on_gpu = false`) rather than over-committing — it does not
//! silently un-pin.
//!
//! ## Single-serve honesty
//!
//! One host serves ONE base model (one supervised `llama-server`); per-persona
//! differentiation is the LoRA genome paged over that base, not a second base.
//! So on a single-serve host "pin a persona to model Y" honestly re-homes the
//! shared base for everyone on this host. Per-persona base divergence arrives
//! with multi-base serving; this verb is the host-level mechanism it will compose.
//!
//! ## Gating
//!
//! `Privileged` — it dictates what occupies GPU memory on this node.

use crate::modules::serving_daemon::ServingIntent;
#[cfg(test)]
use crate::modules::serving_daemon::ServingIntentSnapshot;
use std::sync::Arc;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tokio::sync::watch;
use ts_rs::TS;

use crate::inference::serving_state::ServingSnapshot;
use crate::model_registry::live::{Availability, ModelCatalog};
use crate::modules::serving_daemon::{PinFit, PinFitChecker};
use crate::modules::serving_pin_store::ServingPinStore;
use crate::sdk_codegen::CommandError;

/// Which model to force-serve on this host.
#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema)]
#[ts(
    export,
    export_to = "../../../protocol/typescript/model_registry/ServingPinParams.ts"
)]
pub struct ServingPinParams {
    /// The model id as it appears in `models/list`. Must be downloaded and must
    /// fit a serving lane on this host — fails loud otherwise.
    pub model_id: String,
}

/// What `serving/pin` decided: the model now forced, what was serving before, and
/// the fit numbers it was gated on (so the caller sees the headroom, not just a
/// yes).
#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema)]
#[ts(
    export,
    export_to = "../../../protocol/typescript/model_registry/PinReport.ts"
)]
pub struct PinReport {
    /// The model id now pinned — the daemon's next reconcile swaps the live
    /// server to it.
    pub pinned_model: String,
    /// What the host was serving at pin time (`None` if nothing was live). The
    /// promote/demote "from".
    pub previous_model: Option<String>,
    /// The host-fit served context window the planner will use for the pin.
    pub served_context_window: u32,
    /// The model's weight footprint, GB (what it needs).
    pub weights_gb: f32,
    /// The host's usable serving budget at pin time, GB (what it has).
    pub budget_gb: f32,
    /// Human-readable summary.
    pub detail: String,
}

/// Why a pin was refused, said in words only at the command's edge.
struct PinRefused<'a> {
    model: &'a str,
    fit: &'a PinFit,
    /// Whether the catalog says the model's files are on this node.
    downloaded: bool,
}

impl std::fmt::Display for PinRefused<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let model = self.model;
        match self.fit {
            PinFit::Evaluated { weights_bytes, budget_bytes, .. } => write!(
                f,
                "model '{model}' won't fit a lane in this host's ~{1:.1}GB serving budget right now: a lane holds its ~{0:.1}GB of weights \
                 plus its context, so it can exceed the budget even when the weights alone fit. Pin a smaller model, free VRAM, or leave it \
                 to the autonomic planner.",
                gb(*weights_bytes),
                gb(*budget_bytes)
            ),
            PinFit::NoPlan { weights_bytes, budget_bytes } => write!(
                f,
                "model '{model}' ({:.1}GB of weights) got no serving plan against this host's ~{:.1}GB budget: the planner refused it; nothing was pinned",
                gb(*weights_bytes),
                gb(*budget_bytes)
            ),
            PinFit::NoFootprint { .. } if self.downloaded => write!(f, "model '{model}' has no servable GGUF on disk; nothing was pinned"),
            PinFit::NoFootprint { .. } => write!(f, "model '{model}' is in the catalog but not downloaded: download it first, then pin it"),
        }
    }
}

fn gb(bytes: u64) -> f32 {
    (bytes as f64 / 1_000_000_000.0) as f32
}

crate::action_command! {
    /// Force this host to serve a specific base model — the hard pin behind
    /// promote/demote. Unlike serving/load (which only permits and lets the
    /// planner decide), this FORCES the named model: the planner's candidates are
    /// intersected to it and the next reconcile swaps the live server. Fit-gated:
    /// fails loud if the model is unknown, not downloaded, or won't fit a lane in
    /// the current budget — never silently serves a different model. Release with
    /// serving/unpin. On a single-serve host this re-homes the shared base for
    /// everyone on the node.
    pub struct ServingPin {
        intent: ServingIntent,
        fit: PinFitChecker,
        catalog: Arc<ModelCatalog>,
        serving: watch::Receiver<ServingSnapshot>,
        /// Where the pin is persisted — handed in, never resolved here (a global
        /// resolution let this command's own unit test pin the real machine).
        store: ServingPinStore,
    }
    name: "serving/pin",
    access: Privileged,
    params: ServingPinParams,
    output: PinReport,
    run(this, _ctx, p) => {
        // 1. The model must exist in the live universe — never pin a typo.
        let snap = this.catalog.snapshot();
        let live = snap.get(&p.model_id).ok_or_else(|| {
            CommandError::NotFound(format!("unknown model id '{}': it is not in this node's live model catalog", p.model_id))
        })?;

        // 2. Fit-gate against the live budget BEFORE pinning — the same math the
        //    autonomic tick uses, so this verdict agrees with what the reconcile
        //    would actually do. Refuse loud rather than pin something unservable.
        let (plan, weights_bytes, budget_bytes) = match (this.fit)(&live.model) {
            PinFit::Evaluated { plan, weights_bytes, budget_bytes } if plan.fits_on_gpu => (plan, weights_bytes, budget_bytes),
            fit => return Err(CommandError::Denied(PinRefused { model: &p.model_id, fit: &fit, downloaded: live.status.availability == Availability::Ready }.to_string())),
        };

        // 3. The promote/demote "from" — what is live at the moment we pin.
        let previous_model = this.serving.borrow().active_model.clone();

        // 4. Set the pin. live_candidates now intersects to this model; the
        //    daemon's next tick reconciles the live server to it (sub-second to a
        //    few seconds; observe readiness via serving/status).
        this.intent.set_pin(Some(p.model_id.clone()), true).map_err(|error| CommandError::Denied(error.to_string()))?;
        this.store.save(&p.model_id);

        let detail = match &previous_model {
            Some(prev) if prev == &p.model_id => format!(
                "model '{}' is already live; pin set so the planner can no longer move off it",
                p.model_id
            ),
            Some(prev) => format!(
                "pinned '{}' (was serving '{}'); the daemon will swap the live server on its next tick",
                p.model_id, prev
            ),
            None => format!(
                "pinned '{}' (nothing was serving); the daemon will bring it up on its next tick",
                p.model_id
            ),
        };

        Ok(PinReport {
            pinned_model: p.model_id,
            previous_model,
            served_context_window: plan.served_context_window,
            weights_gb: gb(weights_bytes),
            budget_gb: gb(budget_bytes),
            detail,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inference::planning::serving_plan::ServingPlan;
    use crate::modules::serving_daemon::{PinFit, PinFitChecker};
    use crate::sdk_codegen::{ActionCommand, Ctx};

    fn catalog_and_id() -> (Arc<ModelCatalog>, String) {
        let reg = crate::model_registry::catalog::registry().expect("Rust catalog must validate");
        let catalog = Arc::new(ModelCatalog::from_registry(&reg));
        let id = catalog
            .snapshot()
            .models
            .keys()
            .next()
            .expect("registry has at least one model")
            .clone();
        (catalog, id)
    }

    fn plan(fits: bool) -> ServingPlan {
        ServingPlan {
            base_model: crate::inference::planning::serving_plan::ModelFootprint {
                model_id: "x".into(),
                weights_bytes: 0,
                kv_per_token: 0,
                context_window: 8192,
                capability_rank: 0,
                fixed_per_lane_bytes: 0,
            },
            served_context_window: 8192,
            lanes_bound: crate::inference::planning::serving_plan::LanesBound::Demand,
            lanes: 1,
            grid_overflow_lanes: 0,
            resident_models: 1,
            fits_on_gpu: fits,
            rationale: "test".into(),
        }
    }

    /// A fit-checker that returns the same verdict for every model, built fresh per call.
    fn fixed_fit(verdict: impl Fn() -> PinFit + Send + Sync + 'static) -> PinFitChecker {
        Arc::new(move |_m| verdict())
    }

    fn build(
        fit: PinFitChecker,
        catalog: Arc<ModelCatalog>,
    ) -> (
        ServingPin,
        watch::Receiver<ServingIntentSnapshot>,
        tempfile::TempDir,
    ) {
        let intent = ServingIntent::new(None);
        let pin_rx = intent.subscribe();
        let (_tx, serving) = watch::channel(ServingSnapshot::empty());
        // The store lives under a tempdir the test owns. Before 2026-09-16 the command
        // resolved the machine's real home and this test pinned the box it ran on.
        let dir = tempfile::tempdir().expect("tempdir");
        (
            ServingPin {
                intent,
                fit,
                catalog,
                serving,
                store: ServingPinStore::under_home(dir.path()),
            },
            pin_rx,
            dir,
        )
    }

    // what this catches: the wire name mirrors the file path — the routing
    // contract that lets the typed registry dispatch `serving/pin` to this command.
    #[test]
    fn name_mirrors_path() {
        assert_eq!(ServingPin::NAME, "serving/pin");
    }

    // what this catches: an unknown model id is refused loud as NotFound BEFORE
    // any pin is set — a typo can never silently pin nothing.
    #[tokio::test]
    async fn unknown_model_is_not_found() {
        let (catalog, _id) = catalog_and_id();
        let (cmd, pin_rx, _dir) = build(
            fixed_fit(|| PinFit::Evaluated {
                plan: plan(true),
                weights_bytes: 0,
                budget_bytes: 0,
            }),
            catalog,
        );
        let err = cmd
            .run(
                &Ctx::default(),
                ServingPinParams {
                    model_id: "no-such-model".into(),
                },
            )
            .await
            .expect_err("unknown id must fail loud");
        assert!(matches!(err, CommandError::NotFound(_)));
        assert!(
            pin_rx.borrow().pinned.is_none(),
            "no pin set on a rejected request"
        );
        assert_eq!(pin_rx.borrow().revision, 0);
    }

    // what this catches: a real model that won't fit a lane is refused loud as
    // Denied and the pin is NOT set — the force-serve never silently falls back to
    // a different model.
    #[tokio::test]
    async fn model_that_wont_fit_is_denied() {
        let (catalog, id) = catalog_and_id();
        let (cmd, pin_rx, _dir) = build(
            fixed_fit(|| PinFit::Evaluated {
                plan: plan(false),
                weights_bytes: 30_000_000_000,
                budget_bytes: 8_000_000_000,
            }),
            catalog,
        );
        let err = cmd
            .run(&Ctx::default(), ServingPinParams { model_id: id })
            .await
            .expect_err("over-budget model must be denied");
        assert!(matches!(err, CommandError::Denied(_)));
        assert!(
            pin_rx.borrow().pinned.is_none(),
            "the pin must NOT be set when the model won't fit"
        );
        assert_eq!(pin_rx.borrow().revision, 0);
    }

    // what this catches: a model with no servable artifact (plan None) is denied
    // with the fix named (download it first): never pinned.
    #[tokio::test]
    async fn not_downloaded_is_denied() {
        let (catalog, id) = catalog_and_id();
        let (cmd, pin_rx, _dir) = build(
            fixed_fit(|| PinFit::NoFootprint {
                budget_bytes: 8_000_000_000,
            }),
            catalog,
        );
        let err = cmd
            .run(&Ctx::default(), ServingPinParams { model_id: id })
            .await
            .expect_err("undownloaded model must be denied");
        assert!(matches!(err, CommandError::Denied(_)));
        assert!(pin_rx.borrow().pinned.is_none());
        assert_eq!(pin_rx.borrow().revision, 0, "refused pin changes no intent");
    }

    // what this catches: a model the planner gives no plan at all is refused, never pinned.
    #[tokio::test]
    async fn no_plan_is_denied() {
        let (catalog, id) = catalog_and_id();
        let (cmd, pin_rx, _dir) = build(
            fixed_fit(|| PinFit::NoPlan {
                weights_bytes: 4_000_000_000,
                budget_bytes: 8_000_000_000,
            }),
            catalog,
        );
        let err = cmd
            .run(&Ctx::default(), ServingPinParams { model_id: id })
            .await
            .expect_err("a model with no plan must be denied");
        assert!(matches!(err, CommandError::Denied(_)));
        assert!(pin_rx.borrow().pinned.is_none());
        assert_eq!(pin_rx.borrow().revision, 0, "refused pin changes no intent");
    }

    // what this catches: a fitting model IS pinned — the watch flips to Some(id),
    // which is exactly what live_candidates intersects on, and the report carries
    // the planner's served window.
    #[tokio::test]
    async fn fitting_model_is_pinned() {
        let (catalog, id) = catalog_and_id();
        let (cmd, pin_rx, _dir) = build(
            fixed_fit(|| PinFit::Evaluated {
                plan: plan(true),
                weights_bytes: 4_000_000_000,
                budget_bytes: 40_000_000_000,
            }),
            catalog,
        );
        let report = cmd
            .run(
                &Ctx::default(),
                ServingPinParams {
                    model_id: id.clone(),
                },
            )
            .await
            .expect("fitting model pins");
        assert_eq!(report.pinned_model, id);
        assert_eq!(report.served_context_window, 8192);
        assert_eq!(
            pin_rx.borrow().pinned.as_deref(),
            Some(id.as_str()),
            "the pin watch carries the forced model"
        );
        // what this catches (2026-09-16): the persisted pin lands in THE STORE THE
        // COMMAND HOLDS. This very test used to write ~/.continuum/state/serving-pin.json
        // on every `cargo test`, re-pinning the box to the catalog's first key.
        let stored = ServingPinStore::under_home(_dir.path())
            .load()
            .expect("the pin is persisted to the command's own store");
        assert_eq!(stored.model_id, id);
        assert_eq!(pin_rx.borrow().revision, 1);
        // What this catches: accepted same-value selections and A -> unpin -> A
        // supersede an old restoration even when the final pin value is identical.
        cmd.run(
            &Ctx::default(),
            ServingPinParams {
                model_id: id.clone(),
            },
        )
        .await
        .expect("reaffirm pin");
        assert_eq!(pin_rx.borrow().revision, 2);
        super::super::unpin::ServingUnpin {
            intent: cmd.intent.clone(),
            store: cmd.store.clone(),
        }
        .run(&Ctx::default(), super::super::unpin::ServingUnpinParams {})
        .await
        .expect("unpin");
        cmd.run(
            &Ctx::default(),
            ServingPinParams {
                model_id: id.clone(),
            },
        )
        .await
        .expect("pin again");
        assert_eq!(pin_rx.borrow().revision, 4);
        assert_eq!(pin_rx.borrow().pinned.as_deref(), Some(id.as_str()));
        let unload = super::super::unload::ServingUnload {
            intent: cmd.intent.clone(),
            serving: cmd.serving.clone(),
            catalog: cmd.catalog.clone(),
        };
        unload
            .run(
                &Ctx::default(),
                super::super::unload::ServingUnloadParams {
                    model_id: id.clone(),
                },
            )
            .await
            .expect("suppress known model");
        assert_eq!(pin_rx.borrow().revision, 5);
        assert!(pin_rx.borrow().suppressed.contains(&id));
        let load = super::super::load::ServingLoad {
            intent: cmd.intent.clone(),
            serving: cmd.serving.clone(),
            catalog: cmd.catalog.clone(),
        };
        for revision in [6, 7] {
            load.run(
                &Ctx::default(),
                super::super::load::ServingLoadParams {
                    model_id: id.clone(),
                },
            )
            .await
            .expect("permit or reaffirm known model");
            assert_eq!(pin_rx.borrow().revision, revision);
            assert!(!pin_rx.borrow().suppressed.contains(&id));
        }
        assert!(load
            .run(
                &Ctx::default(),
                super::super::load::ServingLoadParams {
                    model_id: "missing-model".into()
                }
            )
            .await
            .is_err());
        assert!(unload
            .run(
                &Ctx::default(),
                super::super::unload::ServingUnloadParams {
                    model_id: "missing-model".into()
                }
            )
            .await
            .is_err());
        assert_eq!(
            pin_rx.borrow().revision,
            7,
            "unknown load/unload do not change intent"
        );
    }
}
