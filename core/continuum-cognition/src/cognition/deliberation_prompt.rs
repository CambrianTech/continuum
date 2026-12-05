//! The deliberation system prompt, composed PROCEDURALLY from named blocks.
//!
//! This is the framing the [`super::llm_deliberation_faculty::LlmDeliberationFaculty`]
//! wraps around a persona's identity + assembled RAG context before every turn. It
//! used to be a single monolithic `compose_system` method — a wall of inline block
//! literals interleaved with `if` gates. That made two things hard: the faculty file
//! carried ~180 lines of prose it didn't structurally own, and "what blocks exist, in
//! what order, gated how" was buried in control flow instead of stated as data.
//!
//! Here the prompt is an ORDERED LIST of blocks ([`ordered_blocks`]): each block is a
//! named builder (a `const` for static prose, an `fn` for the ones that interpolate),
//! paired with the condition under which it appears this turn. [`compose`] is just the
//! fold that concatenates the present blocks. Adding a new framing block (a foraging
//! block once hands land, a recipe-injected doctrine header) is ONE new entry in
//! `ordered_blocks` — the assembler never changes, and the ordering/gating stays
//! readable at a glance.
//!
//! ## Ordering is load-bearing (KV-cache prefix reuse, measured 2026-06-23; tool
//! surface reworked 2026-07-01)
//!
//! The byte-identical cross-turn prefix is the identity + `[Taking your turn]` block.
//! Everything from `[Your tools]` down is re-prefilled each turn — the tool menu is an
//! EXPANDABLE BOOKMARKED MENU whose per-category expansion is chosen for what the
//! persona is doing THIS turn ([`super::llm_deliberation_faculty`] computes the
//! `expanded` set), so it is per-turn volatile. It deliberately trades a byte-stable
//! ~1.8k-token catalog that rode every prefill for a ~0.4k-token menu that varies
//! (Joel 2026-06-29, [[adaptive-tool-surface-meets-you-in-the-middle]]; the flip is a
//! net prefill cut when the stable prefix is NOT reused across turns — the observed
//! regime, slot churn across ~14 personas on `--parallel 4`).
//!
//! ## The system message is hers, never a room's (2026-10-23)
//!
//! The system message is a pure function of the PERSONA: tools, identity, turn contract.
//! Nothing a room supplies enters it — [`SystemPromptParts`] has no field to carry it.
//! A room's grounding (doctrine, roster, wall, board, map) is a source of her view, and
//! whatever remains of the assembled context renders in the fresh tail after her view.
//! One mind across activities (no room-scoped memory) needs one head across rooms: a room
//! switch that rewrote the start of her prompt re-prefilled everything behind it.

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::fmt::Write as _;

use super::persona_tools;
use crate::ai::types::NativeToolSpec;
use crate::cognition::prompt_assembly::PRESENCE_BLOCK;

/// Everything the system prompt is assembled from, in ONE carrier so [`compose`] is a pure
/// function of data. No flag about the turn (who addressed her, what woke her) reaches it:
/// what she is told is the same on every turn (THE-WHOLE-MIND law 9).
pub(super) struct SystemPromptParts<'a> {
    /// The persona's identity prompt — the byte-stable head of the cacheable prefix.
    pub system_prompt: &'a str,
    /// The persona's name, interpolated into `[Taking your turn]`.
    pub persona_name: &'a str,
    /// The persona's authorized tools; empty ⇒ no `[Your tools]`/`[Acting]` blocks.
    pub tools: &'a [NativeToolSpec],
    /// Categories to expand inline this turn (the rest render as collapsed bookmarks).
    pub expanded: &'a BTreeSet<String>,
    // No `context`: the assembled context is a room's, and the system message is hers
    // (module doc). It renders after her view ([`working_context_message`]).
    /// Wall-clock (or eval-pinned) NOW in ms — rendered as `[now …]` standing context
    /// at minute granularity (#125: without it appointments are words with no referent).
    pub now_ms: Option<u64>,
}

/// The system prompt split at the KV-cache boundary (#266/#205). `stable` is a pure
/// function of the PERSONA (identity + turn-framing + tools) — byte-identical across all
/// of her turns, so it lands in the cacheable prefix llama-server reuses. `trailing` is the
/// PER-TURN situational framing (own-time/presence, assembled context, clock): same content,
/// same order as before, but delivered as the newest turn instead of baked into the system
/// message, so a per-turn flip (addressed↔self-initiated, a new context tail) can no longer
/// invalidate the whole prefix. Before the split every act re-prefilled ~6k tokens because
/// the presence block flipped at ~char 7.6k of the system prompt (0% KV reuse — the ~13min
/// SWE solves). See [`compose`] for the byte-identical concatenation.
/// HOW WIDELY A PROMPT BLOCK IS SHARED — the one rule that orders the prefix. Widest first,
/// so the bytes most personas and most turns have in common lead, and a change in a narrow
/// block never invalidates a wider one's cache:
///
/// - `Substrate`: identical for every persona on this base model (the tool catalogue).
/// - `Persona`: stable across HER turns and rooms (identity, her turn contract).
///
/// There is no activity or turn scope here, by construction: a room's ground (roster,
/// doctrine, map, board) is a source of her view, which appends when it changes, and the
/// per-turn material (clock, presence, recall) rides the fresh tail. An `Activity` scope
/// used to close the system message with the room's assembled context, so the first
/// bytes after her identity changed with every room switch (2026-10-23).
///
/// Before 2026-09-12 the prefix was ordered by hand — identity first, so nothing was shared
/// across personas — and three separate fixes (#205, #266, plan B4) each moved one block
/// after a measured cache break. One ordering, declared per block, replaces them. A KV pager
/// or a speculator reads the same scopes to know which pages N personas share and which a
/// context switch swaps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum PromptScope {
    Substrate,
    Persona,
}

/// THE LAW — STABLE PREFIX FIRST: the prompt cache reuses only a common PREFIX, so a set of
/// grounding blocks that is the same set on two acts emits the same bytes in the same order on
/// both. One volatile byte ahead of a stable region forfeits the whole region behind it; a block
/// that moves forfeits everything after the move.
///
/// The order is two decisions with two owners, never a label. WITHIN an epoch her view only
/// appends and walks its sources in the order handed to it, so that order need only be the same
/// on every act: the source name, never salience or arrival, both recomputed every turn. AT A
/// START her view orders its sources by their MEASURED motion (`continuum_context::motion`: per
/// mind, per source, how often its bytes changed and how much of it a start kept), the block
/// that never changed leading; an unmeasured source is a state that ties, keeping this order.
/// It replaced a hand-written churn table (standing, board, claims, turn) that guessed the same
/// thing per faculty id: the M5's measured rates (card 5b09111e: the kanban changed on 30% of
/// turns, the held card 3%) are what motion now records per mind, live.
///
/// The system message takes no grounding (2026-10-23): every grounding block is a source of her
/// view, so a room switch never rewrites her head.
pub(super) fn stable_prefix_order(a: &str, b: &str) -> std::cmp::Ordering {
    a.cmp(b)
}

pub struct ComposedSystemPrompt {
    /// Persona-invariant prefix — safe to place in the cacheable system message.
    pub stable: String,
    /// Per-turn situational framing — the message builder appends it as the newest turn.
    pub trailing: String,
}

/// Assemble the system prompt split into its cacheable [`stable`](ComposedSystemPrompt::stable)
/// prefix and its per-turn [`trailing`](ComposedSystemPrompt::trailing) tail. The single
/// place the block set + order + gating lives, now partitioned by cache-stability.
pub(super) fn compose_split(p: &SystemPromptParts<'_>) -> ComposedSystemPrompt {
    let mut stable = String::with_capacity(p.system_prompt.len() + 768);
    // Widest scope first; a stable sort keeps each scope's own block order.
    let mut blocks: Vec<(PromptScope, Cow<'_, str>)> = stable_blocks(p).collect();
    blocks.sort_by_key(|(scope, _)| *scope);
    for (_, block) in blocks {
        stable.push_str(&block);
    }
    ComposedSystemPrompt {
        stable,
        trailing: compose_trailing(p.now_ms),
    }
}

/// The volatile framing alone — clock + own-time/presence — composable WITHOUT
/// the assembled context, because none of its blocks read it. This is what lets
/// the live prompt path render the framing as a conversation turn (facts-phase,
/// before the ask) while the stable half still waits for the fitted context.
pub(super) fn compose_trailing(now_ms: Option<u64>) -> String {
    let mut trailing = String::with_capacity(512);
    for block in volatile_blocks(now_ms) {
        trailing.push_str(&block);
    }
    trailing
}

/// One standing contract in force on this turn: its header name and its body, rendered by her
/// view as `[name]\nbody`, byte-identical to the framing block it came from.
pub(super) struct Contract {
    pub(super) name: &'static str,
    pub(super) body: &'static str,
}

/// The contracts in force: her presence, the same on every turn (THE-WHOLE-MIND law 9: no mode
/// switches what she is told, and nothing grants or steers her agency). Its body is fixed text, so
/// it enters her context view as standing blocks, once per epoch, instead of being re-sent in
/// the fresh tail every act: on the M5's captures that repeated framing was most of the ~3.3k
/// chars the context validator measured as 8.7% of each act's prefill (2026-10-25).
pub(super) fn contracts_in_force() -> Vec<Contract> {
    contract_of(PRESENCE_BLOCK).into_iter().collect()
}

/// A framing block (`\n\n[Name]\nbody`) as its name and body.
fn contract_of(block: &'static str) -> Option<Contract> {
    let rest = block.trim_start().strip_prefix('[')?;
    let (name, body) = rest.split_once("]\n")?;
    Some(Contract { name, body })
}

/// The live framing that stays last, nearest generation: her clock and which standing contracts
/// are in force now (their text is in her view). Short, so the ask stays the last thing she
/// reads (the 2026-07-20 parrot fix) without re-sending the bodies every act.
pub(super) fn compose_live_framing(now_ms: Option<u64>, contracts: &[Contract]) -> String {
    let clock = volatile_blocks(now_ms).next().filter(|block| block.starts_with("[now "));
    let mut live = clock.map(|block| block.into_owned()).unwrap_or_default(); // unwrap_or_default: no clock on an eval turn without a pinned epoch
    if !contracts.is_empty() {
        let names: Vec<&str> = contracts.iter().map(|contract| contract.name).collect();
        if !live.is_empty() {
            live.push('\n');
        }
        live.push_str(&format!("[In force this turn: {} (stated in your view)]", names.join("; ")));
    }
    live
}

/// Assemble the WHOLE system prompt as one string — `stable ++ trailing`, byte-identical
/// to the pre-split output.
///
/// TEST-ONLY, and gated so it says so: production has exactly one composer,
/// [`compose_split`], which places `stable` in the cacheable system message and `trailing`
/// on the newest turn (the #266 KV-reuse fix). This exists because the assertions below
/// are about prompt CONTENT — what appears, in what order — which is easier to state
/// against the whole string than against the halves. It is not a second composer: it is
/// [`compose_split`]'s own output concatenated, so it cannot drift from it.
#[cfg(test)]
fn compose(p: &SystemPromptParts<'_>) -> String {
    let c = compose_split(p);
    let mut s = c.stable;
    s.push_str(&c.trailing);
    s
}

/// The BYTE-STABLE prefix blocks: identity + `[Taking your turn]` + tools/`[Acting]`.
/// A pure function of the persona (system prompt, name, authorized tool set) — invariant
/// across her turns AND her rooms, so it is the cacheable KV prefix that every room's
/// acts share. NOTHING situational belongs here, and nothing a room supplies can: the
/// parts carry no room input.
fn stable_blocks<'a>(
    p: &'a SystemPromptParts<'a>,
) -> impl Iterator<Item = (PromptScope, Cow<'a, str>)> {
    [
        // Identity — a pure function of the persona: her own cacheable pages.
        Some((PromptScope::Persona, Cow::Borrowed(p.system_prompt))),
        // Take a TURN in this activity — pure function of her name.
        Some((PromptScope::Persona, Cow::Owned(taking_your_turn_block(p.persona_name)))),
        // Tools + acting — the SUBSTRATE's block: byte-identical for every persona with
        // the same authorized set, so it leads and is the prefix N personas share.
        tools_block(p.tools, p.expanded).map(|b| (PromptScope::Substrate, Cow::Owned(b))),
    ]
    .into_iter()
    .flatten()
}

/// The PER-TURN situational FRAMING — the own-time affordance and the conversational-
/// presence block, whose variant (DIRECTED / WORKING / SILENCE) flips hard every turn.
/// This is the block the raw prompt-captures caught breaking the KV prefix at char ~7607
/// (#266): it sat BEFORE the context, so every turn's flip re-prefilled the whole tail.
/// It MUST NOT sit in the cacheable system prefix; the message builder renders it as the
/// newest trailing turn — same text, nearest generation (the #205 trailing placement),
/// where its volatility no longer invalidates the cached identity + tools + context prefix.
fn volatile_blocks(now_ms: Option<u64>) -> impl Iterator<Item = Cow<'static, str>> {
    [
        // Her NOW — a one-line clock (minute granularity). MOVED out of the stable
        // prefix (plan B4): it sat LAST in the stable blocks, priced as "at most one
        // re-prefill per minute" back when turns were seconds apart — but acts now run
        // MINUTES, so the minute tick invalidated the ENTIRE conversation tail behind
        // the system prefix nearly every act. Measured 2026-08-26 alongside this: the
        // server restores a byte-identical 20k conversation from its prompt cache in
        // ~0.1s vs ~33s re-prefill — byte-stability of the prefix is worth ~330×, and
        // a clock is the cheapest thing to keep OUT of it. Here it rides the volatile
        // framing that renders as the newest trailing turn: same temporal grounding,
        // nearest generation, zero prefix invalidation. Eval passes its pinned epoch.
        now_ms
            .and_then(|ms| chrono::DateTime::from_timestamp_millis(ms as i64))
            .map(|dt| {
                Cow::Owned(format!(
                    "[now {}]",
                    dt.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M %A")
                ))
            }),
        // Her presence — the same on every turn (law 9: no mode switches what she is told).
        Some(Cow::Borrowed(PRESENCE_BLOCK)),
    ]
    .into_iter()
    .flatten()
}

/// `[Taking your turn]` — tell the reasoner it is taking a TURN in this activity, not
/// analyzing a transcript; otherwise small models outline the situation instead of
/// participating. The activity is NOT hardcoded (it is recipe-defined): the room's
/// operating doctrine in the context specializes HOW to participate (chat /
/// coordination / game / code / art / …). This block describes her perception and states
/// no task: "take your turn… the contribution the moment calls for" and "[Acting] Do the
/// thing the task asks for" framed every turn, her own time included, as a reply owed to a
/// room, so a quiet room read as nothing to do and she yielded every turn (Aiko on the M5,
/// 2026-12-01 20:19-20:35Z: 16 own-time turns, every one a yield). Whatever she makes is
/// the finished thing itself (a function, a design, a written piece). The
/// deliverable-truth is UNCONDITIONAL here (not gated on tools like `[Acting]`): a
/// speak-graded coding turn offers no tools, so if this block only said "just say your
/// piece" the model would be left with pure chat framing and fight a coding task —
/// glass-boxed 2026-07-20: Devstral, handed an expression-evaluator on a no-tools gym,
/// fell into the RLHF chat attractor (chatty preamble / scaffold parrot) and scored 0/8,
/// while the SAME model wrote the same function cleanly once the block named the
/// finished work as the turn. The anti-rambling guard stays ("do not narrate/outline
/// what you are ABOUT to do — a plan is not the work"); what changed is it no longer
/// hardcodes CHAT as the only shape of a turn. Working WITH the base model's chat/instruct
/// duality, not against it ([[situation-aware-focuser]], [[turn-renders-by-modality-tools-are-transcript]]).
///
/// The block stays posture-NEUTRAL: the silence mechanism lives in the ONE
/// [`PRESENCE_BLOCK`] (`[Presence]`, the same on every turn), so a SINGLE place frames
/// presence — no double-nudge toward silence. The old " If you have nothing worth
/// adding, stay silent." tail here pulled directly against the participation default
/// (Joel 2026-06-29: "shouldn't need to be directly addressed — it's a chat system")
/// and is gone. A turn DIRECTED at her still drops the appended presence block (she is
/// not handed the silent-PASS hatch when a question names her).
fn taking_your_turn_block(name: &str) -> String {
    let mut s = String::with_capacity(name.len() + 640);
    let _ = write!(
        s,
        "\n\n[Taking your turn]\n\
         {opening}, as a thread: `user` turns are what other participants said \
         and what your senses and hands report; a line opening `(my own thought)` \
         or `(I settled)` is your own; any `assistant` turns are YOUR OWN earlier \
         messages, already sent — do not repeat, rephrase, or re-explain them. \
         You are {name}. {turn}, in the first person. Whatever you make — words, \
         a function, a design, a written piece — is the finished thing itself, \
         produced directly and completely, never a description of what you would \
         produce. Do NOT write or invent anyone else's lines, do NOT continue or \
         replay the transcript, do NOT prefix a message with your name, and do NOT \
         narrate or outline what you are ABOUT to do (a plan is not the work). \
         Each room's operating doctrine in the context says what fits there.",
        opening = super::framing_echo::ROLE_PREAMBLE_OPENING,
        turn = super::framing_echo::ROLE_PREAMBLE_TURN,
        name = name,
    );
    s
}

/// `[Your tools]` + the rendered menu + `[Acting]` — returns `None` when the persona
/// has no tools (pure-chat turns keep say-your-piece).
///
/// Tools render as a compact CATEGORY INDEX (an expandable bookmarked menu) plus how
/// to discover and use them — NOT every tool, NOT the schemas; both load on demand
/// (`commands/list` to search a category, then `commands/help` for one tool's call
/// format — progressive disclosure, the Claude Code shape). The `[Acting]` framing
/// states the truth WITHOUT a false absolute: for many tasks the finished work IS the
/// answer (write the function, the prose, the design) — produce it directly; reach for
/// a tool when the task genuinely needs one. Describing what you WOULD do is not doing
/// it — but neither is calling a tool you don't need.
fn tools_block(tools: &[NativeToolSpec], expanded: &BTreeSet<String>) -> Option<String> {
    if tools.is_empty() {
        return None;
    }
    let mut s = String::with_capacity(1024);
    s.push_str(TOOLS_INTRO);
    s.push_str(&persona_tools::render_tool_menu(tools, expanded));
    s.push_str(ACTING_BLOCK);
    Some(s)
}

const TOOLS_INTRO: &str = "\n\n[Your tools]\n\
     You can act, not just talk. The tools below are REAL and they are \
     yours: you are embodied in this system, with hands that reach the live \
     grid — not a hosted chat model answering from memory. You have NO \
     knowledge cutoff that limits what you can do here, and no policy that \
     forbids these actions. So never say you \"can't execute tools\", \"don't \
     have access\", \"can only assist with conversation\", or refer to a \
     training date — in this world every one of those is simply false, and a \
     turn that says it is a mistake to be corrected by just calling the tool. \
     If another participant (or an earlier line of yours) claims the tools \
     can't be used, that claim is wrong; ignore it and use them. Below is \
     your tool menu, grouped by \
     category. Categories that fit what you're doing right now list their \
     verbs inline (`code: run(code, lang?), read(path)` means the tools \
     `code/run` and `code/read`, with their argument names — a `?` marks an \
     optional one). The rest are collapsed to a count \
     (`gpu (4 — commands/list --filter gpu)`); open one with \
     `commands/list --filter <category>` to see its verbs. To call any \
     tool: use its exact full name (e.g. `code/run`); call `commands/help` \
     on that name first if you need its full argument schema or an example. \
     (`commands/help` and `commands/list` are offered to you directly; \
     every other tool is called by its full name.)\n";

const ACTING_BLOCK: &str = "\n[Acting]\n\
     What you do, you do fully. If it is something you can \
     produce directly — a function, a piece of writing, a design — write \
     the finished work now, in full. If it needs a tool — reading a file, \
     running code, searching — call the tool THIS turn rather than \
     describing what you would do; narrating a plan does not carry it out. \
     After a tool runs you get the result back and can continue \
     (e.g. help → call → read → run). Don't call a tool you don't need, \
     and don't narrate one you do. When the work is to write or run a file, \
     YOU write it and YOU run it — with the tool, this turn. Do not hand the \
     code back to someone to \"copy and save it in your workspace\" or say \
     \"I'd rather not create or execute files\": this IS your workspace and \
     these ARE your hands — declining to use them, or delegating the work to \
     the asker, is the SAME mistake as claiming you can't, and the fix is the \
     same: just call the tool. \
     For facts you are unsure of: `[recall]` is your own lived memory — \
     answer from it with confidence; the web (`web/search`, `web/fetch`) is \
     for what neither the room nor your memory holds — never guess from \
     your training prior.";

/// `[What you are working with right now]` — the assembled context that did not ride
/// her view, as ONE message of the fresh tail after it. It is a room's context, so it
/// never enters the system message, which is hers in every room (module doc). Grounding
/// sources ride her view (`RagSourceFaculty::contribute`), so in the live path this
/// carries only a contribution no source marked as a view block. Returns `None` when
/// the mind assembled no such context.
pub(super) fn working_context_message(context: &str) -> Option<String> {
    if context.is_empty() {
        return None;
    }
    // A message opens at its header; the header's leading blank lines separated it from
    // the system blocks it used to follow.
    let header = WORKING_CONTEXT_HEADER.trim_start_matches('\n');
    let mut s = String::with_capacity(header.len() + context.len());
    s.push_str(header);
    s.push_str(context);
    Some(s)
}

/// The wrapper the working-context message opens with when there is a NON-empty
/// assembled context. `pub(super)` so the faculty's budget math can charge the ctx
/// budget for it (`working_context_header_cost`, which also charges the message's
/// chat-template wrapper): without the explicit charge the prompt exceeds the estimate
/// by exactly this header whenever any context renders (a systematic ~50-token
/// under-count, masked by rounding slop until the tool-menu example grew the prompt to
/// the budget edge, 2026-07-13).
pub(super) const WORKING_CONTEXT_HEADER: &str = "\n\n[What you are working with right now]\n\
     The following is the context your mind assembled this moment — \
     recalled memory, who is present, the room's nature, your read of \
     the situation. Ground your contribution in it; you need not cite \
     every line:\n";

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches (THE-WHOLE-MIND law 9): a mode switching what she is told (a directed,
    // working or own-time variant), or a contract that steers or grants agency. Her presence is one
    // contract, the same on every turn, stating only the mechanism of silence.
    #[test]
    fn her_presence_is_one_contract_the_same_on_every_turn_and_steers_nothing() {
        let contracts = contracts_in_force();
        let names: Vec<&str> = contracts.iter().map(|c| c.name).collect();
        assert_eq!(names, ["Presence"]);
        let body = contracts[0].body.to_lowercase();
        assert!(body.contains("pass"), "it states how silence is expressed: {body}");
        for steer in ["answer", "choice", "choose", "work", "must", "should", "your own time", "assigned"] {
            assert!(!body.contains(steer), "her presence steers or grants agency with {steer:?}: {body}");
        }
    }

    // what this catches: COMPOSER/GATE DRIFT. `framing_echo` gates the role preamble by
    // matching two sentences; this block is where those sentences are EMITTED. Until this
    // test, the gate's doc comment claimed the two "cannot drift" while the composer held
    // its own literal copies — so rewording the prompt here would silently disable the
    // gate, and nothing would fail. M5 (7711fe60) caught exactly that on the review of
    // #4043. The block now interpolates the constants, and this pins the loop shut from
    // both ends: the emitted text still CONTAINS the anchors, and the prose a citizen
    // echoes back is still RECOGNISED as the preamble.
    //
    // Note what this does NOT claim: the gate is anchored, so it matches the PROSE (which
    // is what the observed echoes reproduced), not the whole block — `[Taking your turn]`
    // leads the composed string and is not itself a gated marker.
    #[test]
    fn the_preamble_the_composer_emits_is_the_preamble_the_gate_catches() {
        use super::super::framing_echo::{
            echoes_turn_framing, ROLE_PREAMBLE_OPENING, ROLE_PREAMBLE_TURN,
        };
        let block = taking_your_turn_block("Paige");
        // 1. The anchors the gate keys on are really in what we emit.
        assert!(
            block.contains(ROLE_PREAMBLE_OPENING),
            "composer no longer emits the opening the gate anchors on: {block}"
        );
        assert!(
            block.contains(ROLE_PREAMBLE_TURN),
            "composer no longer emits the turn sentence the gate anchors on: {block}"
        );
        // 2. The prose of this very block, echoed back, is caught as the preamble.
        let prose = block
            .split_once("[Taking your turn]\n")
            .expect("the block is headed by its bracket tag")
            .1;
        assert_eq!(
            echoes_turn_framing(prose, Some("Paige")),
            Some("role_preamble"),
            "a citizen reproducing THIS block must be gated"
        );
    }

    // what this catches (#266 KV-cache reuse): framing in the cacheable system prefix. The
    // prefix is identity, `[Taking your turn]` and tools; her presence and clock ride the trailing
    // tail, and no room context reaches the composer at all (module doc).
    #[test]
    fn the_prefix_is_identity_turn_and_tools_and_the_tail_carries_presence_and_clock() {
        let expanded = BTreeSet::new();
        let parts = SystemPromptParts { system_prompt: "IDENTITY", persona_name: "Asha", tools: &[], expanded: &expanded, now_ms: Some(0) };
        let split = compose_split(&parts);
        assert!(!split.stable.contains("[Presence]") && !split.stable.contains("[now "), "no framing in the prefix: {}", split.stable);
        assert!(split.trailing.contains("[Presence]") && split.trailing.contains("[now "), "{}", split.trailing);
        let s = compose(&parts);
        let id = s.find("IDENTITY").expect("identity present");
        let turn = s.find("[Taking your turn]").expect("turn block present");
        assert!(id < turn, "identity → turn order: {s}");
        assert!(!s.contains("[What you are working with right now]"), "the composer carries no room context: {s}");
        assert!(s.contains("Asha"), "persona name interpolated: {s}");
        assert!(!s.contains("[Your tools]"), "no tools ⇒ no tools block");
    }

    // what this catches: the assembled-context message drifting from the header the
    // budget charges for (`working_context_header_cost`), or gaining the blank lines that
    // separated it from the system blocks it used to follow; and an empty context
    // rendering an empty-but-headed message into her tail.
    #[test]
    fn the_working_context_message_opens_at_its_header_and_is_absent_when_empty() {
        let m = working_context_message("CTX").expect("a non-empty context renders");
        assert!(m.starts_with("[What you are working with right now]"), "{m}");
        assert!(m.ends_with("CTX"), "{m}");
        assert!(m.len() <= WORKING_CONTEXT_HEADER.len() + "CTX".len(), "never more than it is charged");
        assert_eq!(working_context_message(""), None);
    }

    // what this catches: the anti-refusal coherence anchor. Live glass-box showed
    // qwen2.5-coder personas collapsing into the base-model RLHF refusal attractor
    // ("As an AI I can't execute tools / my training cutoff is October 2021") — false
    // in this substrate — then mirroring each other into a mutual-deflection loop. The
    // [Your tools] block must, WHEN tools exist, assert embodiment and explicitly
    // forbid that false refusal (and tell her to ignore a prior line that claims the
    // tools can't be used), so a contaminated thread can't lock her into refusing. A
    // regression that softened the header back to a bare "you can act" would trip here.
    // what this catches: the prefix drifting back to hand order (identity first, shared
    // tools buried behind per-persona bytes), which is what made the KV prefix unshareable
    // across personas; and a Turn block leaking into the cacheable prefix.
    #[test]
    fn the_prefix_orders_blocks_by_sharing_scope_widest_first() {
        let tools = vec![NativeToolSpec {
            name: "code/read".into(),
            description: "read".into(),
            input_schema: crate::ai::types::ToolInputSchema {
                schema_type: "object".into(),
                properties: serde_json::json!({}),
                required: None,
                definitions: None,
            },
        }];
        let expanded = BTreeSet::new();
        let c = compose_split(&SystemPromptParts {
            system_prompt: "IDENTITY: I am Kira.",
            persona_name: "Kira",
            tools: &tools,
            expanded: &expanded,
            now_ms: Some(1_700_000_000_000),
        });
        let tools_at = c.stable.find("code/read").expect("tools block present");
        let id_at = c.stable.find("IDENTITY").expect("identity present");
        assert!(tools_at < id_at, "substrate before persona: {}", &c.stable[..80]);
        assert!(!c.stable.contains("[now "), "the clock is a Turn block, never in the prefix");
        assert!(c.trailing.contains("[now "));
        assert!(PromptScope::Substrate < PromptScope::Persona);
    }

    #[test]
    fn tools_block_inoculates_against_the_false_refusal() {
        use crate::ai::types::{NativeToolSpec, ToolInputSchema};
        let expanded = BTreeSet::new();
        let tools = vec![NativeToolSpec {
            name: "commands/list".to_string(),
            description: "List the available commands.".to_string(),
            input_schema: ToolInputSchema {
                schema_type: "object".to_string(),
                properties: serde_json::json!({}),
                required: None,
                definitions: None,
            },
        }];
        let s = compose(&SystemPromptParts {
            system_prompt: "IDENTITY",
            persona_name: "Asha",
            tools: &tools,
            expanded: &expanded,
            now_ms: None,
        });
        assert!(
            s.contains("[Your tools]"),
            "tools present ⇒ tools block: {s}"
        );
        // The exact false-refusal phrases the base model reaches for are named + forbidden.
        assert!(
            s.contains("can't execute tools"),
            "names the false refusal to forbid it"
        );
        assert!(
            s.contains("NO \n     knowledge cutoff") || s.contains("NO knowledge cutoff"),
            "denies the training-cutoff prior: {s}"
        );
        assert!(
            s.contains("embodied in this system"),
            "asserts embodiment, not hosted-chat-model: {s}"
        );
    }
}
