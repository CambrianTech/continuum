use super::*;
use crate::cognition::conversation::Wake as Calls;

/// What the loop head carries between wake selections: what calls her, as her senses publish
/// it (object model 5.7), taken once they start; and a Perceive wake waiting for its recheck,
/// so a line her inbox takes never also starts a self-turn.
#[derive(Default)]
pub(super) struct MindWakeState {
    calling: Option<continuum_flow::dataflow::Reader<crate::persona::senses::Calling>>,
    perceive_recheck: Option<(tokio::time::Instant, uuid::Uuid)>,
    /// Whether she has woken for something else since an ownerless deferral was last retried:
    /// such an input is retried at her next wake of any kind, never on a clock and never twice
    /// in a row.
    woke_since_retry: bool,
    /// Her own momentum: her last turn moved her work (`Momentum::Continue`), so she
    /// continues at once (in this room, if one) unless a line is already waiting for her.
    continuing: std::collections::VecDeque<Option<uuid::Uuid>>,
    visit: Option<CameraVisit>,
    visited: Option<(uuid::Uuid, uuid::Uuid)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CameraVisit {
    Selected(uuid::Uuid),
    Attending(uuid::Uuid),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ViewProgress {
    Absent,
    InFlight,
    Settled(crate::persona::senses::Looked),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CameraBoundary {
    Return(ViewProgress),
    Quiet,
    Visited,
    Current,
    PendingInput,
    Visit(uuid::Uuid),
}

impl MindWakeState {
    // A self-tick with no requested room follows her current claim on each wake.
    // Only a detour needs to retain the actual room she left.
    pub(super) fn return_room(&self, requested: Option<uuid::Uuid>, current: uuid::Uuid) -> Option<uuid::Uuid> {
        if matches!(self.visit, Some(CameraVisit::Selected(_))) { Some(current) } else { requested }
    }

    pub(super) fn record_view(&mut self, view: (uuid::Uuid, uuid::Uuid)) {
        self.visited = Some(view);
    }

    pub(super) fn next_continuation(&self) -> Option<uuid::Uuid> {
        self.continuing.front().copied().flatten()
    }

    pub(super) fn resume(&mut self, room: Option<uuid::Uuid>) {
        if !self.continuing.contains(&room) {
            self.continuing.push_back(room);
        }
    }

    // Read current state without consuming a different activity's ordinary wake.
    fn camera_call(&self) -> Option<(uuid::Uuid, uuid::Uuid)> {
        self.calling.as_ref()?.while_open()?.value.visit.filter(|view| Some(*view) != self.visited)
    }

    /// The same receipt drives the decision on a self turn and a message turn.
    pub(super) fn after_act(
        &mut self,
        room: uuid::Uuid,
        pending: &crate::persona::wake_backlog::PendingInput,
        camera: Option<&crate::persona::senses::TurnSight>,
    ) -> bool {
        let progress = match camera {
            None => ViewProgress::Absent,
            Some(view) => match view.outcome() {
                Some(outcome) => ViewProgress::Settled(outcome),
                None => ViewProgress::InFlight,
            },
        };
        self.rotate(room, pending, progress)
    }

    /// Only an executed act that actually handed off has work to resume.
    /// Continue from the room's retained results, never redeliver the triggering line.
    pub(super) fn after_message_act(
        &mut self,
        room: uuid::Uuid,
        pending: &crate::persona::wake_backlog::PendingInput,
        camera: Option<&crate::persona::senses::TurnSight>,
    ) -> bool {
        if !self.after_act(room, pending, camera) {
            return false;
        }
        self.resume(Some(room));
        true
    }

    fn rotate(&mut self, current: uuid::Uuid, pending: &crate::persona::wake_backlog::PendingInput, progress: ViewProgress) -> bool {
        // A detour returns at an act boundary when its view was read or could
        // no longer bind. A queued room by itself never cuts a turn short.
        let attending = self.visit == Some(CameraVisit::Attending(current));
        let call = self.calling.as_ref().and_then(|reader| reader.while_open()?.value.visit);
        let decision = match call {
            _ if attending && !self.continuing.is_empty() && progress != ViewProgress::InFlight => CameraBoundary::Return(progress),
            None => CameraBoundary::Quiet,
            Some(view) if Some(view) == self.visited => CameraBoundary::Visited,
            Some((room, _)) if room == current => CameraBoundary::Current,
            Some((room, _)) if !pending.permits_perception(room) => CameraBoundary::PendingInput,
            Some((room, _)) => CameraBoundary::Visit(room),
        };
        continuum_base::probe!(
            class = "persona.turn.camera_boundary",
            room = %current,
            call = ?call,
            decision = ?decision,
            retained = ?self.next_continuation(),
            "camera decision at a completed act"
        );
        match decision {
            CameraBoundary::Visit(room) => {
                self.visit = Some(CameraVisit::Selected(room));
                true
            }
            CameraBoundary::Return(_) => {
                self.visit = None;
                true
            }
            CameraBoundary::Quiet | CameraBoundary::Visited | CameraBoundary::Current
            | CameraBoundary::PendingInput => false,
        }
    }

    fn visit_if_live(&mut self, pending: &crate::persona::wake_backlog::PendingInput) -> Option<Wake> {
        let CameraVisit::Selected(selected) = self.visit.take()? else { return None; };
        let (room, notice) = self.camera_call()?;
        if selected != room || !pending.permits_perception(room) { return None; }
        // A continuation is work to do, not proof this room is receiving frames.
        // One live wake satisfies both requests. Leave the queue untouched if
        // the offer changed, was withdrawn or is now blocked by an input.
        self.continuing.retain(|queued| *queued != Some(room));
        self.visit = Some(CameraVisit::Attending(room));
        self.visited = Some((room, notice));
        Some(self.perceive(room, Some(notice)))
    }

    /// Only a line which can also arrive via the inbox needs its recheck.
    /// A view is already available, and was selected by her own senses.
    fn perceive(&mut self, activity: uuid::Uuid, camera: Option<uuid::Uuid>) -> Wake {
        if camera.is_some() {
            if self.perceive_recheck.is_some_and(|(_, room)| room == activity) {
                self.perceive_recheck = None;
            }
            return Wake::Mind { why: "perceive", room: Some(activity) };
        }
        self.perceive_recheck = Some((tokio::time::Instant::now() + PERCEIVE_SETTLE, activity));
        Wake::Idle
    }
}

/// What a per-iteration step tells the loop to do next.
pub(super) enum LoopStep {
    Continue,
    Proceed,
}

/// One wake selection: take what calls her once her senses start, mark her idle, and block on
/// the biased select between the wire, her mind, and the heartbeat. Returns the wake plus the
/// directed-pending generation observed before the wait.
pub(super) async fn await_wake(
    me: uuid::Uuid,
    conversation: &mut dyn CitizenConversation,
    outcome: &mut ServeOutcome,
    opts: &ServeOptions,
    deferred_input: &crate::persona::wake_backlog::PendingInput,
    mind: &mut MindWakeState,
) -> (Wake, crate::cognition::directed_pending::Observation) {
    if mind.calling.is_none() {
        mind.calling = crate::persona::senses::of(me).map(|senses| senses.calling());
    }
    let quiesced = opts.quiesced.load(std::sync::atomic::Ordering::Relaxed);
    // BIASED: a line already in her inbox beats her own mind's wake. Without the
    // order, a directed line that made her yield a parked lane wait could
    // lose the next wake to a self-cycle again (random branch choice) — a yield
    // storm (Lorcan: 12 yields in 5 min, measured 2026-09-04) that ended only
    // when the event arm happened to win.
    let pending_before_wake = crate::cognition::directed_pending::observe(me);
    // An input deferred with no capacity owner is retried now, at her first wake since its
    // last attempt: the wake that brought her here is the event.
    if mind.woke_since_retry {
        if let Some(message) = deferred_input.deferred_without_owner() {
            mind.woke_since_retry = false;
            return (Wake::Retry(message), pending_before_wake);
        }
    }
    // A directed flag means poll her inbox first. A filtered line can leave
    // that flag set without anything to take. Either way, resolve her own
    // selected view and retained work in exactly one place.
    let continuing = !mind.continuing.is_empty() && deferred_input.permits_self_tick();
    let momentum = !quiesced && (matches!(mind.visit, Some(CameraVisit::Selected(_))) || continuing);
    let inbox_first = !momentum || crate::cognition::directed_pending::is_pending(me);
    let wake = tokio::select! {
        biased;
        ev = next_event(conversation, &mut *outcome), if inbox_first => match ev {
            Some(m) => Wake::Msg(m),
            None => Wake::Stop,
        },
        room = deferred_input.ready_self_room(), if !quiesced && inbox_first => Wake::Mind { why: "capacity", room: Some(room) },
        _ = std::future::ready(()), if momentum => match mind.visit_if_live(deferred_input) {
            Some(wake) => {
                continuum_base::probe!(class = "persona.turn.visit_taken", viewer = %me, inbox_polled = inbox_first,
                    "her selected view survived the inbox and is still live");
                wake
            }
            None if continuing => Wake::Mind { why: "continuing", room: mind.continuing.pop_front().flatten() },
            // The selected offer disappeared and no thread is ready. Its
            // selection was consumed, so the next iteration can park.
            None => Wake::Idle,
        },
        // An input refused for capacity is retried when its capacity owner frees.
        message = deferred_input.when_capacity_frees() => Wake::Retry(message),
        // Her mind's wake is read when she is free and not quiesced: an unread change waits in
        // the state (never lost, never queued) until then.
        calls = next_calling(&mut mind.calling, deferred_input), if !quiesced => match calls {
            Some((Calls::Perceive { activity, .. }, camera)) => mind.perceive(activity, camera),
            Some((taken @ (Calls::Continuation { .. } | Calls::Resume), _)) => {
                let why = if taken == Calls::Resume { "resume" } else { "continuation" };
                her_senses_took(me, taken).await;
                Wake::Mind { why, room: her_continuation_room(me, (opts.now_ms)()) }
            }
            // Her own time: no room is implied; the turn starts from her whole view.
            Some((Calls::Own, _)) => Wake::Mind { why: "own", room: None },
            None => Wake::Idle,
        },
        _ = sleep_until_some(mind.perceive_recheck.filter(|(_, room)| deferred_input.permits_perception(*room)).map(|(at, _)| at)), if !quiesced => {
            let activity = mind.perceive_recheck.take().map(|(_, a)| a);
            let still_pending = |a| mind.calling.as_ref().and_then(|c| c.latest()).is_some_and(|c| c.value.pending.contains(&a));
            match activity {
                Some(a) if still_pending(a) => Wake::Mind { why: "perceive", room: Some(a) },
                _ => Wake::Idle,
            }
        },
    };
    mind.woke_since_retry = !matches!(wake, Wake::Retry(_));
    (wake, pending_before_wake)
}

/// Quiescence under an eval-preemption lease: suspends WANDERING, never reachability.
/// `Continue` = the loop skips this wake; `Proceed` = serve it.
pub(super) fn quiesce_gate(opts: &ServeOptions, wake: &Wake) -> LoopStep {
    // QUIESCE HONORS ITS OWN CONTRACT (Joel, 2026-08-30: "I could call
    // them up or dm — just want to make sure we're not into singular
    // activity mode again"). The lease's documented promise is "skips
    // INITIATING self-directed turns — she stays online and still answers
    // explicit work" — but this arm was implemented as a full coma
    // (neither ticks NOR inbound; DMs buffered until the lease dropped).
    // The coma's original justification — an in-flight conversation would
    // keep the GPU busy through the measurement — predates the slot
    // economy: a directed reply now decodes on its own slot under a
    // permit sized to the served slots, without touching the measured
    // lane's KV. So: a quiesced citizen SKIPS her self-cycles (no
    // wandering; the measured lane keeps its quiet) and still ANSWERS
    // when addressed — like a colleague heads-down on a build who still
    // picks up the phone.
    if opts.quiesced.load(std::sync::atomic::Ordering::Relaxed) {
        match wake {
            // Her mind's wake arm is disabled while quiesced, so what calls her stays unread
            // in her senses' state and is read at her first wake after the lease drops.
            Wake::Mind { .. } | Wake::Idle => return LoopStep::Continue,
            Wake::Msg(_) | Wake::Retry(_) => continuum_base::probe!(
                class = "persona.quiesced.directed_served",
                "quiesced citizen serving an inbound turn — leases suspend wandering, never reachability"
            ),
            // Stop falls through to the arm below.
            Wake::Stop => {}
        }
    }
    LoopStep::Proceed
}

#[cfg(test)]
mod tests {
    use super::*;

    // track0313: a visit was selected twice and the old room immediately
    // resumed both times. Exercise the inbox poll, not just the view helper.
    #[tokio::test(start_paused = true)]
    async fn a_filtered_line_cannot_displace_a_live_camera_visit() {
        use crate::cognition::{conversation::scripted_conversation::ScriptedConversation, directed_pending};
        use crate::persona::{senses::Calling, wake_backlog::PendingInput};
        use continuum_flow::dataflow::{state, OwnerId, Provenance, RunId, StageId, StageIncarnation, TopicName};
        use uuid::Uuid;
        let (me, work, room) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let (mut owner, reader) = state(TopicName("test/camera/inbox"));
        let mut mind = MindWakeState { calling: Some(reader), ..Default::default() };
        let pending = PendingInput::default();
        let opts = ServeOptions::default();
        let mut outcome = ServeOutcome::default();
        let notice = Uuid::new_v4();
        owner.publish(Calling { visit: Some((room, notice)), ..Default::default() }, Provenance {
            by: RunId {
                incarnation: StageIncarnation { stage: StageId::named("senses"), owner: OwnerId(me), epoch: 1 },
                seq: 1,
            },
            from: Vec::new(),
        });
        assert!(mind.after_act(work, &pending, None));
        mind.resume(mind.return_room(None, work));
        directed_pending::signal(me);
        let line = IncomingMessage {
            event_id: Uuid::new_v4(), lamport: 1, peer_id: Uuid::new_v4(), room_id: work,
            text: "directed".into(), work: None, media: Vec::new(),
        };
        let mut inbox = ScriptedConversation::new().with_events(vec![Ok(Some(line.clone()))]);
        inbox.prime().await.unwrap();
        let (wake, _) = await_wake(me, &mut inbox, &mut outcome, &opts, &pending, &mut mind).await;
        assert!(matches!(wake, Wake::Msg(m) if m == line));
        assert_eq!(mind.next_continuation(), Some(work));
        let mut idle = ScriptedConversation::new().with_idle_inbox();
        let (wake, observed) = await_wake(me, &mut idle, &mut outcome, &opts, &pending, &mut mind).await;
        directed_pending::acknowledge(me, observed);
        assert!(matches!(wake, Wake::Mind { why: "perceive", room: Some(r) } if r == room));
        assert_eq!(mind.visited, Some((room, notice)));
        assert!(mind.rotate(room, &pending, ViewProgress::Settled(crate::persona::senses::Looked::Read)));
        let (wake, _) = await_wake(me, &mut idle, &mut outcome, &opts, &pending, &mut mind).await;
        assert!(matches!(wake, Wake::Mind { why: "continuing", room: Some(r) } if r == work));
        assert!(mind.continuing.is_empty());
    }

    // A changing camera must not strand held work or force alternation on every act.
    #[tokio::test]
    async fn camera_rotation_preserves_work_and_consumes_only_a_live_selection() {
        use crate::cognition::conversation::salience::{Salience, SalienceLevel};
        use crate::persona::{senses::Calling, wake_backlog::PendingInput};
        use continuum_flow::dataflow::{state, OwnerId, Provenance, RunId, StageId, StageIncarnation, TopicName};
        use uuid::Uuid;
        let work = Uuid::from_u128(1);
        let room = Uuid::from_u128(2);
        let pending = PendingInput::default();
        let (mut owner, reader) = state(TopicName("test/camera/rotation"));
        let mut mind = MindWakeState { calling: Some(reader), ..Default::default() };
        let mut salience = Salience::QUIET;
        salience.level = SalienceLevel::Addressed;
        let mut publish = |seq, camera: Option<Uuid>| {
            owner.publish(Calling {
                wake: Some(Calls::Perceive { activity: work, salience: salience.clone() }),
                pending: [work, room].into(),
                camera: None,
                visit: camera.map(|notice| (room, notice)),
            }, Provenance {
                by: RunId {
                    incarnation: StageIncarnation { stage: StageId::named("senses"), owner: OwnerId(room), epoch: 1 },
                    seq,
                },
                from: Vec::new(),
            });
        };
        publish(1, Some(Uuid::from_u128(3)));
        assert!(!mind.rotate(room, &pending, ViewProgress::InFlight));
        assert!(mind.rotate(work, &pending, ViewProgress::InFlight));
        publish(2, None);
        assert!(mind.visit_if_live(&pending).is_none());
        assert!(!mind.rotate(work, &pending, ViewProgress::InFlight));
        // A room turn may still be acting long after the room's camera closed.
        // An ordinary act accrues no continuation. A handoff keeps exactly its own room.
        assert!(!mind.after_message_act(work, &pending, None));
        assert!(mind.continuing.is_empty());
        publish(3, Some(Uuid::from_u128(4)));
        assert!(mind.after_message_act(work, &pending, None));
        assert_eq!(mind.next_continuation(), Some(work));
        assert!(matches!(mind.visit_if_live(&pending), Some(Wake::Mind { room: Some(id), .. }) if id == room));
        assert!(mind.camera_call().is_none());
        // An outstanding frame may span more than one act.
        assert!(!mind.rotate(room, &pending, ViewProgress::InFlight));
        assert!(!mind.rotate(room, &pending, ViewProgress::InFlight));
        assert!(mind.rotate(room, &pending, ViewProgress::Settled(crate::persona::senses::Looked::Read)));
        assert!(!mind.rotate(room, &pending, ViewProgress::Settled(crate::persona::senses::Looked::Read)));
        mind.resume(Some(room));
        assert_eq!(mind.continuing.pop_front().flatten(), Some(work));
        assert!(!mind.rotate(work, &pending, ViewProgress::InFlight));
        assert_eq!(mind.continuing.pop_front().flatten(), Some(room));
        assert!(!mind.rotate(room, &pending, ViewProgress::InFlight));
        publish(4, Some(Uuid::from_u128(5)));
        assert!(mind.rotate(work, &pending, ViewProgress::InFlight));
        let other = Uuid::from_u128(6);
        mind.resume(Some(other));
        assert!(mind.rotate(work, &pending, ViewProgress::InFlight));
        assert!(matches!(mind.visit_if_live(&pending), Some(Wake::Mind { room: Some(id), .. }) if id == room));
        assert!(!mind.rotate(work, &pending, ViewProgress::InFlight));
        mind.resume(Some(room));
        // A new view in a queued room used to be suppressed indefinitely
        // while work in another room kept producing acts (5090, silent0154).
        publish(5, Some(Uuid::from_u128(7)));
        assert!(mind.rotate(work, &pending, ViewProgress::InFlight));
        publish(6, None);
        assert!(mind.visit_if_live(&pending).is_none());
        assert_eq!(mind.continuing.iter().copied().collect::<Vec<_>>(), [Some(other), Some(room)]);
        publish(7, Some(Uuid::from_u128(7)));
        assert!(mind.after_message_act(work, &pending, None));
        assert!(matches!(mind.visit_if_live(&pending), Some(Wake::Mind { room: Some(id), .. }) if id == room));
        assert_eq!(mind.continuing.pop_front().flatten(), Some(other));
        assert_eq!(mind.continuing.pop_front().flatten(), Some(work));
        assert!(mind.continuing.is_empty());
        mind.record_view((room, Uuid::from_u128(7)));
        assert!(!mind.rotate(work, &pending, ViewProgress::InFlight));
        publish(8, Some(Uuid::from_u128(8)));
        assert!(mind.rotate(work, &pending, ViewProgress::InFlight));
        assert_eq!(mind.return_room(None, work), Some(work));
        publish(9, None);
        assert!(mind.visit_if_live(&pending).is_none());
        // Ordinary momentum re-resolves focus after both acquiring and releasing a claim.
        for current in [work, room] {
            mind.resume(mind.return_room(None, current));
            assert_eq!(mind.continuing.pop_front(), Some(None));
        }
        assert_eq!(mind.return_room(Some(room), room), Some(room));
        assert!(!mind.rotate(work, &pending, ViewProgress::InFlight));
    }

    #[test]
    fn a_ready_camera_never_waits_for_a_chat_echo_or_erases_another_rooms_recheck() {
        let mut mind = MindWakeState::default();
        let room = uuid::Uuid::from_u128(3);
        let studio = uuid::Uuid::from_u128(4);
        let notice = uuid::Uuid::from_u128(5);
        assert!(matches!(mind.perceive(room, None), Wake::Idle));
        let pending = mind.perceive_recheck;
        assert!(pending.is_some());
        assert!(matches!(mind.perceive(studio, Some(notice)), Wake::Mind { room: Some(id), .. } if id == studio));
        assert_eq!(mind.perceive_recheck, pending);
        assert!(matches!(mind.perceive(room, Some(uuid::Uuid::from_u128(6))), Wake::Mind { room: Some(id), .. } if id == room));
        assert!(mind.perceive_recheck.is_none());
    }

    #[test]
    fn an_unavailable_view_releases_only_the_detour() {
        let mut mind = MindWakeState::default();
        let pending = crate::persona::wake_backlog::PendingInput::default();
        let room = uuid::Uuid::from_u128(1);
        let work = uuid::Uuid::from_u128(2);
        mind.resume(Some(work));
        assert!(!mind.rotate(room, &pending, ViewProgress::Settled(crate::persona::senses::Looked::Read)));
        mind.visit = Some(CameraVisit::Attending(room));
        assert!(mind.rotate(room, &pending, ViewProgress::Absent));
        assert_eq!(mind.next_continuation(), Some(work));
    }
}
