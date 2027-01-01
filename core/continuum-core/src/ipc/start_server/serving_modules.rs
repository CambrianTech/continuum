//! Boot phase 4: the serving daemon and the modules that watch or feed it.

use super::*;

pub(super) fn register_serving_daemon(
    runtime: &Arc<Runtime>,
    gpu_manager: &Arc<GpuMemoryManager>,
    system_monitor: &Arc<SystemResourceMonitor>,
    resource_daemon: &Arc<crate::resources::ResourceDaemon>,
    model_catalog: &Arc<crate::model_registry::live::ModelCatalog>,
) -> std::io::Result<Arc<crate::modules::serving_daemon::ServingDaemonModule>> {
    // ServingDaemonModule — the ever-present control loop that decides (and
    // re-decides every tick) how this host serves persona inference: which base
    // model, how many continuous-batching lanes, how many models warm. Budget
    // comes from the LIVE free-memory monitor (organic ebb/flow — drops when a
    // game/build/renderer grabs memory) capped at physical VRAM. It is ONE
    // consumer of the holistic resource budget the PressureBroker arbitrates
    // across inference + TTS/STT + classifier CNNs + renderers; next refinement
    // is negotiating an arbitrated share from the broker rather than reading
    // raw free memory. Registered after the monitor so it can read it.
    // Timed: `boot.construct` bills the whole preceding span to `serving`, so this is the
    // ONLY way to tell how much of that number is actually this constructor (see the span
    // note above). If this reads small while the `serving` row stays huge, the cost is a
    // neighbour's and the row was never about the serving daemon.
    let t_serving = std::time::Instant::now();
    // The pin store is built HERE, once, under the continuum home — the daemon and
    // its pin/unpin commands are handed the handle and never resolve a path of their
    // own (a global resolution let a unit test pin the real machine, 2026-09-16).
    let pin_store = crate::modules::serving_pin_store::ServingPinStore::under_home(
        &crate::paths::continuum_home().map_err(|e| {
            std::io::Error::other(format!("serving pin store needs the continuum home: {e}"))
        })?,
    );
    // The node's ONE engine, in this process: serving drives it through the same control seam it
    // drove llama-server through, and publishes it once so every resident (and the re-home
    // reconciler) binds to this handle. Nothing is launched for residents; the weights load once.
    // Its lane captures every decision (which mind steps), issue and outcome, through the
    // node's capture writer into each decision's own log
    // (under the captures retention), in exact windows of the plan's 15 minutes (SELECTION.md; Codex, 2026-11-29).
    let lane_capture = crate::inference::backends::persona_scheduler::lane_capture::LaneCapture::to(crate::inference::backends::persona_scheduler::lane_capture::Sinks {
        // plain data in its own fixed layout (decide::packed): nothing encoded field by field
        lane: Arc::new(continuum_capture::decision_frames::PackedFrames(continuum_capture::decision_frames::DecisionFrames::new(continuum_capture::capture_writer::Delivery::Node, continuum_capture::decision_frames::LANE_OWNER, continuum_capture::decision_frames::WINDOW))),
    });
    // In-work learning is OFF on every node until card e3b4760d lands (2026-12-27). A step that learns adds her shadow on
    // her labelled prefill rows, and those rows' cells are the ones her stream goes on serving from and saves: her
    // context then holds cells computed under an adapter nobody has evaluated (read from source by Cormac, Codex and
    // Fable; the lesson walk already restores her tail for this reason, the in-work step does not). The PR that makes labelled rows learn
    // on a branch beside her stream is #6656; it is turned back on here, from the learner's one policy owner
    // (`learn_policy`), in its own change, once that fix reads zero on both backends and a mind whose context held
    // such cells has turned her view over with it off.
    let engine = Arc::new(crate::inference::in_process_engine::InProcessEngine::new(lane_capture, None));
    if crate::inference::in_process_engine::install(Arc::clone(&engine)).is_err() {
        return Err(std::io::Error::other("the node's in-process engine was installed twice"));
    }
    // The serving state's one writer, on the node's bus: the trainer and every other reader hear
    // each change there (serving/snapshot). A second writer on the node is a wiring defect.
    let serving = crate::inference::serving_state::ServingState::on(
        continuum_sage::component::node(),
        crate::inference::serving_state::ServingSnapshot::empty(),
    )
    .map_err(|taken| std::io::Error::other(format!("the node's serving state was claimed twice ({})", taken.0 .0)))?;
    let serving_daemon = Arc::new(crate::modules::serving_daemon::ServingDaemonModule::with_control(
        gpu_manager.clone(),
        system_monitor.clone(),
        resource_daemon.clone(),
        crate::inference::llama_server::Served::in_process(engine),
        model_catalog.clone(),
        pin_store,
        serving,
    ));
    // Training admission reads governed memory under this gate (aae8af55).
    crate::inference::serving_lifecycle::LifecycleGate::set_global(serving_daemon.lifecycle_gate());
    continuum_base::probe!(
        class = "boot.stretch",
        stretch = "serving_span",
        step = "serving_daemon_new",
        ms = t_serving.elapsed().as_millis() as u64,
        "pre-bind stretch step"
    );
    // DECLARE OURSELVES TO THE AUTHORITY BEFORE THE PLANNER CAN TICK (#438). The authority
    // budgets serving via `budget_for_replacing` — available PLUS serving's own residency —
    // and that add-back is keyed on serving being a registered consumer. Attaching the planner
    // first left a window where a plan could run with serving unregistered, so its OWN resident
    // model counted as an external squeeze: `usable_gb = 0` on a 53 GiB board. See
    // `declare_to_memory_authority`. These two lines are ORDER-DEPENDENT; do not swap them.
    serving_daemon.declare_to_memory_authority();
    // The lane plan is a MEMORY decision, so it runs on the ONE memory authority's tick,
    // not serving's own (MEMORY-AUTHORITY-DAEMON slice 1b). Serving's tick only reconciles
    // the llama-server to the authority-published plan.
    serving_daemon.register_planner_on_authority_tick();
    runtime.register(serving_daemon.clone());

    // A node with no serveable coder model pulls the ladder FLOOR (the 1.5B, #4154)
    // instead of stranding on unfit on-disk weights — the missing wire that made deleting
    // the 0.5B strand a weak tier (the Intel box, 2026-09-17). Watches serving's snapshot;
    // fetches off its own tick, honoring the host's rate-limit headers.
    runtime.register(Arc::new(
        crate::modules::floor_fetch::FloorFetchModule::new(
            serving_daemon.subscribe_serving(),
            system_monitor.clone(),
            Arc::clone(model_catalog),
        ),
    ));

    // The cadence-deploy DECISION, in Rust (replacing the Unix-only track-canary.sh shell
    // jack): watches the tracked branch tip and records a DeployRequest for the supervisor
    // when a green tip differs from the running build. Never reboots. Degrades safely with
    // no checkout/gh (card ee76c0df). Registered after serving: it reads serving's hold, and
    // launches no handoff while live work holds the engine (card fd833a10).
    runtime.register(Arc::new(crate::modules::deploy_tracker::DeployTrackerModule::new(
        serving_daemon.subscribe_serving(),
    )));

    // #79: expose the one per-machine resource authority's accounting board as a typed
    // read command (`resources/board`). The daemon owns its background poll + watch
    // snapshot; this thin module wraps the same `Arc<ResourceDaemon>` so the measured
    // per-consumer attributions + drift are readable by an operator, a persona, or a
    // grid peer — the reporting half of "accurate footprint() drift-reporting."
    runtime.register(Arc::new(
        crate::modules::resources_module::ResourcesModule::new(resource_daemon.clone()),
    ));
    Ok(serving_daemon)
}
