//! The notes the substrate reports in place of a call she did not commit: their reserved names,
//! the one decoding of those names, and what each tells her.

/// Reserved pseudo-name for "arguments were emitted with NO tool name anywhere".
/// Namespaced with a space so it can never collide with a real command, and so a
/// citizen cannot summon this arm by guessing it.
pub(crate) const NAMELESS_ARGS_SENTINEL: &str = "tools/<no name given>";

/// Reserved pseudo-name for "the generation ended INSIDE the reasoning channel" —
/// content empty, reasoning present, no liftable call anywhere in the thinking.
/// Same uncallable namespace as [`NAMELESS_ARGS_SENTINEL`]; same contract:
/// REPORTED, never executed. The teacher arm below is the accommodation for
/// thinking models (any of them — the reasoning channel is an adapter fact, not a
/// model sniff): her thinking already landed in working memory, so the next
/// generation `drive_to_settle` grants starts from her own conclusions.
pub(crate) const THINK_ONLY_SENTINEL: &str = "tools/<think-only turn>";

/// Reserved pseudo-name for "the generation ended AT the output limit with text but no
/// committed tool call" — a cut act. Same uncallable namespace and contract as its
/// siblings: REPORTED, never executed. The deliberation faculty records what she was
/// composing into her working memory before routing this, so the teacher below names
/// the event and the retry starts from that record instead of re-deriving the world
/// (Kimi, 2026-09-25: "every Length cut is a micro-deploy with no wake-up record").
pub(crate) const CUT_AT_LIMIT_SENTINEL: &str = "tools/<cut at the output limit>";

/// Reserved pseudo-name for "the engine halted her answer as a runaway repeat": one passage
/// repeated past everything she wrote before it. Not a limit: told it was one, she wrote the same
/// passage again every act (Aiko on the M5, 2026-12-06). Same contract as its siblings: REPORTED,
/// never executed; the faculty records what she was composing before routing it.
pub(crate) const REPEATED_SENTINEL: &str = "tools/<answer halted repeating itself>";

/// Reserved pseudo-name for "the generation ended AT the output limit while she was still
/// THINKING": content empty, the reasoning cut mid-way. Nothing is lifted out of a cut
/// thought: the last call she was weighing is not a call she chose (BigMama and Cormac,
/// 2026-10-06: an 8,504-token think cut at the cap, then a half-formed code/run lifted from
/// its tail, which failed). Same uncallable namespace and contract as its siblings: REPORTED,
/// never executed; her thinking is already in working memory, and she decides.
pub(crate) const THOUGHT_CUT_SENTINEL: &str = "tools/<thought cut at the output limit>";

/// A reported note: the substrate REPORTING a turn's shape (no name given, a think-only turn, a
/// cut at the output limit), never a command that runs. Typed once here, from the exact reserved
/// name the faculty wrote, and handled BEFORE dispatch: it never reaches the router, so it is
/// never permission-checked as a command path (the M5, 2026-11-04: every cut note logged
/// `routing.acl.refused` for `tools/<thought cut at the output limit>`) and never refused as one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ReportedNote {
    NamelessArgs,
    ThinkOnly,
    CutAtLimit,
    Repeated,
    ThoughtCut,
}

impl ReportedNote {
    pub(crate) const ALL: [Self; 5] = [Self::NamelessArgs, Self::ThinkOnly, Self::CutAtLimit, Self::Repeated, Self::ThoughtCut];

    /// The reserved name the faculty writes for this note.
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::NamelessArgs => NAMELESS_ARGS_SENTINEL,
            Self::ThinkOnly => THINK_ONLY_SENTINEL,
            Self::CutAtLimit => CUT_AT_LIMIT_SENTINEL,
            Self::Repeated => REPEATED_SENTINEL,
            Self::ThoughtCut => THOUGHT_CUT_SENTINEL,
        }
    }

    /// The note a call's name reports, if it is one: the one decoding of the reserved names.
    pub(crate) fn of(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|note| note.name() == name)
    }

    /// What she reads for this note when nothing she wrote needs quoting back: what happened and
    /// her way out. The nameless note quotes her arguments, so its text is built where they are.
    pub(crate) fn teaching(self) -> Option<&'static str> {
        match self {
            Self::ThinkOnly => Some(
                "Your whole generation was private reasoning — the turn ended inside the \
                thinking channel, so nothing was said and nothing ran. Your thinking is \
                saved in your working memory, but nobody else can see it, and it is not \
                an answer or an action. Commit now: call a tool \
                (`tool/name({\"arg\": \"value\"})`), or state your conclusion as plain \
                text, or PASS. You have already done the thinking — put the conclusion \
                in the answer.",
            ),
            Self::ThoughtCut => Some(
                "Your thinking reached the output limit before you decided anything, so \
                nothing ran and nothing changed. Any tool call you were weighing when it \
                was cut was NOT run for you. Your thinking so far is saved in your working \
                memory. Decide from where you got to: call a tool, state your conclusion \
                as plain text, or PASS.",
            ),
            // Name WHERE her draft is, never 'noted in your working memory': pointing nowhere, it sent
            // Delia (IntelMac, 2026-11-11, 45+ min) reopening saved outputs to find it, each reopen
            // nesting the last. The draft is the fact `HeldAct::fact` records, by its exact opening words.
            Self::CutAtLimit => Some(
                "Your last generation reached the output limit before a tool call was \
                committed, so NOTHING ran and nothing changed — the act did not land. \
                Your draft is already in front of you: the line in your own thoughts that \
                begins \"my last act was CUT at the output limit\" quotes what you were \
                composing. It is not in any saved output, so do not open outputs to find it. \
                Do not re-check or redo earlier work that already landed. Commit the call \
                now, with a smaller payload: state only what changed, not the full history, \
                or split a large note across calls.",
            ),
            // Her draft is the fact `HeldAct::fact` records, by its exact opening words.
            Self::Repeated => Some(
                "Your last answer became one passage repeating itself over and over, so the \
                engine halted it: NOTHING ran and nothing changed. No limit cut it, so a \
                longer answer would only repeat longer. Your draft is in front of you: the \
                line in your own thoughts that begins \"my last act was HALTED\". Write the \
                act again differently: say each thing once, keep it short, and commit the \
                call.",
            ),
            Self::NamelessArgs => None,
        }
    }
}

/// Whether `name` is a [`ReportedNote`]. The one owner of that test: the refusal probe skips them,
/// dispatch answers them without the router, and stop-drain S2 never records one as an effect.
pub(crate) fn is_reported_sentinel(name: &str) -> bool {
    ReportedNote::of(name).is_some()
}
