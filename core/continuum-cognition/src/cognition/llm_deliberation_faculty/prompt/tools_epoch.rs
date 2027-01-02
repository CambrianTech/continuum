//! Her hands as one consumer in the window's one allocation, and one SET per epoch of her head
//! (plan goal 10: tools are working sets).
//!
//! Each verb is an item with levels generated from its schema (`tool_surface::levels`: whole,
//! summary, pointer), so a window too small for her verbs whole shows them smaller, never refuses
//! the turn: her floor is every verb at its pointer (its name, its parameters' names and the
//! `commands/help` handle that opens it), and she is never handless (Aiko on the M5, 2026-11-07:
//! her core hands whole, 11,377 tokens, refused her turns on a 30,566 window). Which verbs are her
//! hands stays the surface's decision; how much of each she sees is the allocation's, searched with
//! every other part of her prompt (`continuum_context::search`).
//!
//! # The set outlives her view's turnovers
//!
//! Keeping the level alone still re-selected the set every act from that act's affordances (a
//! dirty worktree offers `git_diff`, a held card `get_task`): Aiko on the M5, 2026-10-29, 19 of
//! 89 requests changed the head, every one in the tool list. Holding the set per epoch of her
//! VIEW still re-selected it at every turnover, from that act's grant, and a turnover starts the
//! claim at her core hands: on the M5, 2026-10-31 on 526bbe418, Aris's set flipped between her
//! 38-verb hands and her 23-verb core within one room, and every cold prefill in two hours (13 of
//! 13, Aris and Benchy, ~40k tokens at 100+ s each) followed a head change, while every restore
//! behind an unchanged head came back warm. A view turnover re-renders only what follows the
//! head; re-selecting the head there turned a view re-prefill into a whole one.
//!
//! So the set AND its levels (her verbs' and her menu's, `framing.rs`) are held across her view's
//! turnovers ([`ToolsEpoch`]) and change only:
//! - when the window cannot hold them (`delib.tools.epoch_level_lost`): re-chosen within it, and
//!   held;
//! - when the moves her held cards give her change (`delib.tools.epoch_moves_changed`), or the
//!   window now holds them at more detail (the allocation's rise: both ways, no collapse is
//!   permanent), at the next start of her view that funds what the new head adds, never mid-epoch:
//!   a card's transition is a new epoch of her hands, one cached prefix (STATE-DRIVEN-SURFACE.md);
//!   at once when a card's deciding move (`work/review`, `work/submit`) names a verb the head lacks
//!   (`delib.tools.epoch_turned_for_moves`), whether or not her server takes `tail_tools`: the served
//!   model calls what its template's tools block renders, and a deciding verb left to the tail was
//!   named and never called (below); her other moves wait for the epoch;
//! - when her surface is rebuilt (`rebuild_tool_surface` clears it).
//!
//! # The template puts her hands at the head
//!
//! The served model's chat template (Qwen3.6-35B-A3B's, read from its GGUF on the M5) renders the
//! tool schemas first of all (`<|im_start|>system` then `# Tools` and `<tools>…</tools>`), before
//! her system text: a set that changes rewrites the head and every token behind it. A held card's
//! transition re-selected the set at once, mid-epoch, and the whole prompt went cold. So a changed
//! set waits for her view's next start, where everything after the system text is re-rendered
//! anyway; until then the epoch keeps its set, and the verbs the new moves add ride the tail
//! (`tail_tools`, after her messages, outside the prefix): the engine reads a call of one as a
//! native call, and her view names them ([`TAIL_MOVES`]).
//!
//! # A deciding move never waits on the tail
//!
//! The tail makes a verb callable; it does not make her call it. The M5, 2026-12-30 19:26Z-21:20Z on
//! d074cc4b87 (`inference.generate.exit`): 83 turns carried tail verbs and none called one; a resident
//! holding a review claim carried `work/review` in 23 turns, named it in 21, and every turn's one call
//! was a head verb (the same shape as 2026-12-19, before her view named tail verbs at all). Her
//! verdict, and the merge verbs beside it, were unreachable until her head's next epoch. So the one
//! move a card cannot be done without turns her head over in the act that meets it: one re-read of
//! that one stream, paid when she holds the card, never at a deploy.
//!
//! # A build's changes wait for the epoch too
//!
//! Her head's TEXT is held as it was sent (`SentHead`), not only which verbs and levels it shows: a build that
//! adds one optional parameter renders other bytes for the same set, and every resident re-read her whole context
//! from there (the M5, 2026-12-17 17:20Z: five minds, 1.05M tokens). While her epoch holds, the text sent goes
//! again byte for byte; what the build changed is a block of her view ([`HEAD_CHANGES`]), appended once, and her
//! head renders the new text at its next epoch. A call is always checked against the verb as it is now.
//!
//! The trade, stated: a verb whose affordance appears later, or that her learned head would add,
//! is not in her head until one of those changes. On a server that takes `tail_tools` her learned
//! head's loaded verbs still ride the tail every act (after the messages, never in the prefix),
//! so a verb she loads stays callable at once; on one that does not, `commands/help` plus the
//! executor's dispatch by name still reach it. A held verb whose affordance vanished stays in the
//! set: its command refuses a call that no longer applies.

use std::collections::BTreeSet;
use std::sync::Arc;

use continuum_context::allocation::{id, ActPlan, Head};

use continuum_persona_engine::protocol::ActivityId;

use super::framing::FramingOffer;
use super::heads::StreamHead;
use super::*;
use crate::cognition::tool_surface::{tool_surface_tokens_of, SelectedSurface, ToolSet, ToolsLeveled, VerbChange};
use crate::cognition::working_memory::held_tools::{KeptHead, SentHead};
use crate::cognition::work_preconditions::WorkVerb;

/// What her head holds for its epoch: one type with what her checkpoint keeps
/// (`working_memory::held_tools`), so a restart resumes it as it resumes her view.
pub(in super::super) use crate::cognition::working_memory::held_tools::HeldTools as ToolsEpoch;

impl ToolsEpoch {
    /// The menu categories her head holds expanded.
    pub(in super::super) fn menu(&self) -> &BTreeSet<String> {
        &self.menu
    }
}

/// This act's hands before the allocation: her surface whole, its verbs as a consumer, and the
/// levels her head holds.
pub(in super::super) struct ToolsOffer {
    surface: SelectedSurface,
    set: ToolSet,
    leveled: ToolsLeveled,
    /// The held levels as rungs of `leveled`, when her head holds this set.
    held: Option<Vec<usize>>,
    kept: bool,
    moves: Vec<String>,
    /// The set her changed moves select, adopted at her head's next epoch.
    adopt: Option<SelectedSurface>,
}

/// This act's hands before they are priced: the surface it sends, selected once an act, and the verbs her held
/// cards' moves add to its tail. The tail is callable and never rendered (the engine's parser and grammar accept
/// it; her prompt is her head), so what rides it is said in her view or she cannot know it is hers (the M5,
/// 2026-12-19 03:17Z, build 2b75c83685: Benchy held a review card whose `work/review` had ridden her tail since
/// 02:26Z, reported the verb absent, and went to the shell).
pub(in super::super) struct Hands {
    /// The activity these hands are for, and when: her tool head's hold is read by both.
    activity: ActivityId,
    at: continuum_base::time::EpochMs,
    surface: SelectedSurface,
    kept: bool,
    moves: Vec<String>,
    adopt: Option<SelectedSurface>,
    /// How many verbs her moves added to the tail this epoch: the last of `surface.tail`, read where the request carries them.
    riding: usize,
    /// The levels her held head shows its verbs at.
    levels: Option<Vec<usize>>,
    /// Her tail's verbs as the served chat template declares tools; `None` with no tail or no such declaration.
    declared: Option<std::sync::Arc<str>>,
}

impl Hands {
    /// Whether these are the hands her head already holds: nothing was selected again.
    #[cfg(test)]
    pub(in super::super) fn kept(&self) -> bool {
        self.kept
    }

    /// The verbs on her tail, as her view's block ([`TAIL_MOVES`]); `None` when there is nothing to say.
    ///
    /// With the served template's own declaration of them (`declared`), every verb on her tail is said: the ones
    /// she loaded by asking for a manual and the ones her moves added. Said as a signature line or in a manual, a
    /// tail verb was admitted by the sampler and never called: the M5, 2027-01-02, builds 12291e21eb to
    /// 7d8ad95994, 78 resident turns holding one and no call of one; and one fixed request on that engine, the verb
    /// on the tail, 0 of 3 with its manual and JSON signature, 4 of 4 with the template's declaration (card
    /// 21601ad6). Without a declaration (an adapter with no template to ask, a template with no one clean answer)
    /// the verbs her moves added are still said as signatures, as before.
    pub(in super::super) fn said(&self) -> Option<String> {
        if let Some(declared) = self.declared.as_deref() {
            return Some(format!("The tools declared below are not in the list at the top, which is the one your context began with. They are yours now, and you call them in exactly the same format:\n\n{declared}")); // cold: only while a verb rides her tail
        }
        let riding = &self.surface.tail[self.surface.tail.len() - self.riding..];
        if riding.is_empty() {
            return None;
        }
        let mut said = String::from("These tools are not in the list at the top, which is the one your context began with. They are yours now: each line below is a function signature like the ones listed there, and you call it in exactly the same format:"); // cold: only while a held card's verb rides her tail, until her head's next epoch lists it
        for spec in riding {
            say_tool(&mut said, spec);
        }
        Some(said)
    }
}

impl ToolsOffer {
    /// Her hands as the allocation's head part: what she acts through, so a price choice never shows
    /// a verb below its summary (`continuum_context::ladder::Consumer::Actionable`).
    pub(in super::super) fn head(&self) -> Head {
        Head { leveled: self.leveled.leveled.clone(), held: self.held.clone(), consumer: continuum_context::ladder::Consumer::Actionable }
    }

    /// The canonical names her surface sends.
    pub(in super::super) fn names(&self) -> &[String] {
        &self.set.names
    }
}

/// The head's next epoch: the surface and menu it adopts, and what it adds to the head (in the
/// allocation's unit, measured from the rendered heads), which a start of her view must fund before
/// it is adopted.
pub(in super::super) struct NextHead {
    surface: SelectedSurface,
    levels: Vec<usize>,
    menu: BTreeSet<String>,
    /// The verbs its menu lists: every verb she is authorized for when it begins (its head is rewritten anyway).
    listed: Vec<String>,
    pub(in super::super) growth: usize,
}

/// The block of her view that says what a build changed of the head she holds.
pub(in super::super) const HEAD_CHANGES: &str = "Changed tools";
/// The block of her view that names the verbs her held cards' moves need and her head does not list.
pub(in super::super) const TAIL_MOVES: &str = "More tools";

/// How an act's head came to be the one it sends, said on the act's seams probe (`delib.prompt.seams`, `head`) so
/// an engine divergence at the head joins to its cause per stream: under `Kept` the engine was sent the text this
/// stream holds, so a divergence there is a stale or misplaced head (card 0ca40589); under the other two the head
/// changed on purpose.
#[derive(Clone, Copy, Debug)]
pub(in super::super) enum HeadSent {
    /// The head this stream holds, in the text it was sent with.
    Kept,
    /// A head chosen by this act: the stream's first, or one turned over because she could not act through the held one.
    Began,
    /// The next head, adopted at a start of her view that funded it.
    Adopted,
}

/// One stream's head as an act sends it, published once the act is accepted
/// ([`LlmDeliberationFaculty::commit_tools`]): the activity whose stream it heads, what it holds and the text it was
/// sent with.
#[derive(Clone, Debug)]
pub struct HeldHead {
    activity: ActivityId,
    how: HeadSent,
    tools: ToolsEpoch,
    sent: SentHead,
}

impl HeldHead {
    /// How this head came to be the one its act sends.
    pub(in super::super) fn how(&self) -> HeadSent {
        self.how
    }
}

/// This act's hands after the allocation.
pub(in super::super) struct ToolsChoice {
    /// The activity whose stream this act's head is sent on.
    activity: ActivityId,
    /// What the budget charges and the request sends.
    pub(in super::super) sent: SelectedSurface,
    levels: Vec<usize>,
    kept: bool,
    moves: Vec<String>,
    /// Her menu's expanded categories this act.
    pub(in super::super) menu: BTreeSet<String>,
    /// Her system message this act: as her head was sent, or composed where no text of it is held.
    pub(in super::super) system: Arc<str>,
    /// What her head adopts at its next epoch: her changed moves' set, or her held levels risen.
    pub(in super::super) next: Option<NextHead>,
}

/// Why her head turned over before its epoch ended: the two changes that leave her unable to act.
#[derive(Clone, Copy, Debug)]
enum HeadTurned {
    /// A held card's deciding move names a verb her head lacks.
    Moves,
    /// A call of hers was refused for a parameter its verb now requires and the text she holds never declared.
    Uncallable,
}

/// Whether turning her head over gives her a card's deciding move (`work/review` on a review card,
/// `work/submit` on her own): her `moves` name it, `head` lacks it, and `fresh` (the set her moves
/// select now) lists it. It is the one move whose absence leaves her unable to do the card's work.
/// A deciding verb no turnover would add (her surface does not list it) turns nothing: her stream
/// would be re-read at every change of her moves and the verb would still not be hers.
fn deciding_verb_gained(head: &[String], moves: &[String], fresh: &[String]) -> bool {
    let deciding = [WorkVerb::Review.command(), WorkVerb::Submit.command()];
    let lists = |set: &[String], verb: &String| set.iter().any(|name| name == verb);
    moves.iter().any(|mv| deciding.contains(&mv.as_str()) && !lists(head, mv) && lists(fresh, mv))
}

impl LlmDeliberationFaculty {
    /// This act's hands, selected once: her held set while her head holds one (the verbs her new
    /// moves add ride the tail until her head's next epoch), else this act's selection. Demand
    /// never depends on a grant.
    pub(in super::super) fn hands(&self, ws: &Workspace) -> Hands {
        let activity = crate::cognition::context_streams::activity::of_step(ws);
        let at = super::super::tool_surface::now_of(ws);
        let KeptHead { tools: held, sent: sent_head } = self.held_head(activity);
        let moves = ws.moves();
        let fresh = self.select_tool_surface(ws);
        let changed = held.as_ref().is_some_and(|held| held.moves != moves);
        let binding = self.binding.load();
        let tail_rides = binding.adapter.accepts_tail_tools(binding.requested_model());
        // Whether a card's deciding move (her verdict on a review card, her submission on her own)
        // names a verb the head she holds lacks: the one change that leaves her unable to do the
        // card's work. Any other move waits for her head's next epoch, reachable by name meanwhile:
        // turning the head over for it re-prefills her whole context (the M5, 2026-12-16 02:20Z,
        // Aiko and Aris: a card's heartbeat and state verbs turned 340k-token heads over that had
        // resumed warm).
        let missing = held.as_ref().is_some_and(|held| changed && deciding_verb_gained(&held.names, &moves, &self.surface.names_of(&fresh)));
        // A call of hers refused for a field this build requires and the head she holds never declared: said in her
        // view it is still not in her tool list, and she writes the call her list shows, refused every time (Aris on
        // the M5, 2026-12-27, `work/note` for hours). Her head turns when SHE meets it, never when the build changes:
        // turned at the deploy, every stream of every mind was re-read whole for a verb most of them never called (the
        // M5, 2026-12-27: 700k tokens, two acts by four residents in 54 minutes).
        let uncallable = held.as_ref().zip(sent_head.as_ref()).zip(self.working_memory.as_deref()).is_some_and(|((held, sent), memory)| {
            memory.tool_head().hold_at(at, Some(activity)).any_unmet(|unmet| self.surface.never_declared(held, sent, unmet))
        });
        let turned = if uncallable {
            Some(HeadTurned::Uncallable)
        } else if missing {
            // tail or no tail: a deciding verb left to ride it was never called (the module doc's receipts)
            Some(HeadTurned::Moves)
        } else {
            None
        };
        let mut riding = 0;
        let (surface, kept, adopt) = match (held.as_ref(), turned) {
            // A card's deciding move needs a verb her head lacks: in her head it would arrive only at
            // its next epoch, hours away on a long context (Atlas on the M5, 2026-12-16: a held review
            // card, `work/review` absent, two refused `work/submit`s and no way to give her verdict).
            // A move she cannot make, or a verb she cannot call, costs more than one cold prefill, so
            // her head turns over now.
            (Some(held), Some(why)) => {
                continuum_base::probe!(
                    class = "delib.tools.epoch_turned_for_moves",
                    persona = %self.persona_name,
                    why = ?why,
                    held_moves = %held.moves.join(","),
                    moves = %moves.join(","),
                    "her head cannot do what she holds (a deciding move it lacks, or a verb that now requires a parameter it never declared): it adopts this build's set now"
                );
                (fresh, false, None)
            }
            (Some(held), None) => {
                if changed && held.waiting != moves {
                    continuum_base::probe!(
                        class = "delib.tools.epoch_moves_changed",
                        persona = %self.persona_name,
                        held_moves = %held.moves.join(","),
                        moves = %moves.join(","),
                        "a held card's transition changed the moves in her hands: her tool set changes at her head's next epoch; its new verbs ride the tail until then"
                    );
                }
                let mut sent = self.surface.retained(&held.names, held.reason, sent_head.as_ref());
                let resent = self.surface.names_of(&sent);
                if held.names.iter().any(|name| !resent.contains(name)) {
                    let unheld: Vec<&str> = held.names.iter().filter(|name| !resent.contains(name)).map(String::as_str).collect(); // cold: only when her held head names a verb her surface no longer authorizes, a defect that is reported
                    // With no text of it held, a verb her surface no longer authorizes leaves her head shorter than the
                    // bytes her engine holds: every token after it re-prefills (the M5, 2026-12-16
                    // 02:56Z: Aiko diverged at 6,977 of 294,344, her engine holding `code_git_merge`).
                    continuum_base::probe!(
                        class = "delib.tools.held_verb_unauthorized",
                        persona = %self.persona_name,
                        unheld = %unheld.join(","),
                        held = held.names.len(),
                        "her held head names verbs her surface does not authorize: the head she resumes is not the one her engine holds"
                    );
                }
                sent.tail = fresh.tail.clone(); // the verbs she loaded ride the tail, outside the prefix
                let mut adopt = None;
                if changed {
                    // The verbs her new moves add that the held head lacks ride the tail now.
                    let head = self.surface.names_of(&sent);
                    let added = self.surface.names_of(&fresh).into_iter().filter(|name| !head.contains(name)).collect::<Vec<_>>();
                    let added = self.surface.retained(&added, fresh.reason, None).specs.as_deref().map(<[_]>::to_vec).unwrap_or_default(); // unwrap_or_default: a surface with no tools adds no verbs
                    let loaded = sent.tail.len();
                    for spec in added {
                        if !sent.tail[..loaded].iter().any(|held| held.name == spec.name) {
                            sent.tail.push(spec);
                        }
                    }
                    riding = sent.tail.len() - loaded;
                }
                // Her next epoch renders this build's text, whether her moves or the build changed it.
                if changed || sent_head.as_ref().is_some_and(|sent| self.head_is_stale(held, sent)) {
                    adopt = Some(fresh);
                }
                (sent, true, adopt)
            }
            (None, _) => (fresh, false, None),
        };
        if !tail_rides {
            riding = 0; // a server that takes no tail makes none of them callable: nothing to say
        }
        let declared = (tail_rides && !surface.tail.is_empty()).then(|| binding.adapter.declares_tools(binding.requested_model(), &surface.tail)).flatten();
        Hands { activity, at, surface, kept, moves, adopt, riding, levels: held.map(|held| held.levels), declared }
    }

    /// `hands` as the allocation's consumer, its verbs leveled at this act's price.
    pub(in super::super) fn offer_of(&self, hands: Hands, charge: &dyn Fn(usize) -> u32) -> ToolsOffer {
        let Hands { activity, at, surface, kept, moves, adopt, levels, .. } = hands;
        let set = self.tool_set_of((at, activity), &surface, &moves);
        let leveled = set.leveled(charge);
        // Her held levels price her head in the act that turns it over too, as they always have for the `Moves`
        // turnover. What pricing a turned head as new would change is not measured (#6630).
        let held = levels.as_ref().and_then(|levels| set.rungs_of(&leveled, levels));
        ToolsOffer { surface, set, leveled, held, kept, moves, adopt }
    }

    /// Read or change `activity`'s head: the one its stream holds, resumed from her checkpoint at this faculty's
    /// first read of it ([`Self::resumed_head`]).
    fn head_of<R>(&self, activity: ActivityId, change: impl FnOnce(&mut StreamHead) -> R) -> R {
        self.heads.with(activity, || self.resumed_head(activity), change)
    }

    /// A restart resumes the head her checkpoint kept for `activity`, as `advance_view` resumes its view: once, at
    /// this faculty's first read of that stream's head, so a surface rebuilt later is chosen afresh and never
    /// re-adopts it. A verb this build no longer offers has one level, the text it was sent with.
    fn resumed_head(&self, activity: ActivityId) -> KeptHead {
        let Some(memory) = self.working_memory.as_deref() else {
            return KeptHead::default(); // no working memory keeps no head: the stream's first is chosen
        };
        let KeptHead { tools, sent } = memory.kept_head(activity);
        let tools = tools.map(|mut tools| {
            for (name, level) in tools.names.iter().zip(tools.levels.iter_mut()) {
                if self.surface.offered(name).is_none() {
                    *level = 0;
                }
            }
            tools
        });
        KeptHead { tools, sent }
    }

    /// Whether this build renders other text for the head she holds.
    fn head_is_stale(&self, held: &ToolsEpoch, sent: &SentHead) -> bool {
        *sent.system != *self.compose_head(&held.listed, &held.menu, None).stable || !self.surface.changes_since(held, sent).is_empty()
    }

    /// What this build changed of the tools in the head she holds, said as her view's block; `None` when nothing did.
    pub(in super::super) fn head_changes(&self, activity: ActivityId) -> Option<String> {
        let KeptHead { tools, sent } = self.held_head(activity);
        let changes = self.surface.changes_since(tools.as_ref()?, sent.as_ref()?);
        if changes.is_empty() {
            return None;
        }
        let mut said = String::from("The tool list at the top is the one your context began with. These are different now; use them as they are here:");
        for change in &changes {
            match change {
                VerbChange::Changed { now } => say_tool(&mut said, now),
                VerbChange::Withdrawn { verb } => said.push_str(&format!("\n{verb}: no longer available")),
            }
        }
        Some(said)
    }

    /// `surface` as a consumer, its verbs ranked by her held cards' moves and the head her tool head holds for `activity`.
    fn tool_set_of(&self, (at, activity): (continuum_base::time::EpochMs, ActivityId), surface: &SelectedSurface, moves: &[String]) -> ToolSet {
        let head = self.working_memory.as_ref().and_then(|wm| wm.tool_head().hold_at(at, Some(activity)).head).unwrap_or_default(); // unwrap_or_default: no learned head ranks no verb by use
        self.surface.tool_set(surface, moves, &head)
    }

    /// The surface the allocation's levels buy, and what her head adopts at its next epoch. A
    /// window that could no longer hold her held levels re-chose them, and says so.
    pub(in super::super) fn granted_tools(&self, ws: &Workspace, offer: ToolsOffer, framing: &FramingOffer, act: &ActPlan, charge: &dyn Fn(usize) -> u32) -> ToolsChoice {
        let ToolsOffer { surface, set, leveled, held, kept, moves, adopt } = offer;
        let rungs = act.chosen(id::TOOLS).map_or_else(|| leveled.leveled.at_limit().rungs, |choice| choice.rungs.clone()); // map_or_else: an unchosen part sits at its hard limit
        let levels = set.levels_of(&leveled, &rungs);
        let menu_rungs = act.chosen(id::FRAMING).map_or_else(|| framing.leveled.at_limit().rungs, |choice| choice.rungs.clone()); // map_or_else: as above
        let menu = framing.expanded(&menu_rungs);
        if act.lost(id::TOOLS) || act.lost(id::FRAMING) {
            continuum_base::probe!(
                class = "delib.tools.epoch_level_lost",
                persona = %self.persona_name,
                held = held.as_ref().map_or(0, |rungs| leveled.leveled.cost_of(rungs)), // map_or: no held set held nothing
                chosen = leveled.leveled.cost_of(&rungs),
                "the window could not hold her head's levels: they were re-chosen within it, and the whole prompt re-prefills"
            );
        }
        let demand = set.render(&set.whole()).1;
        let mut sent = surface.clone().at_levels(&set, &levels).with_demand(demand);
        // Her held text goes again only while her head is kept: a head turned over (`HeadTurned`) names the same verbs
        // at the same levels, and it is this build's text she must be sent.
        let activity = crate::cognition::context_streams::activity::of_step(ws);
        let held_text = if kept {
            let names = self.surface.names_of(&sent);
            self.head_of(activity, |head| head.held.text_for(&names, &levels, &menu))
        } else {
            None
        };
        let system = match held_text {
            Some(held) => {
                if let Some(specs) = sent.specs.as_mut() {
                    *specs = held.specs;
                    sent.tokens = tool_surface_tokens_of(specs);
                }
                held.system
            }
            None => Arc::from(self.compose_head(&self.menu_listed(activity), &menu, ws.now_ms).stable),
        };
        // Her learned head reserves the head her next epoch would hold, within this act's grant.
        self.reserve_next_head(ws, act.granted(id::TOOLS));
        let rise_menu = act.rise(id::FRAMING).map(|choice| framing.expanded(&choice.rungs));
        // The next head's parts: her changed moves' set (at the levels this act's tools claim, or
        // its rise, buys) or her held set risen, and her menu risen or as it is.
        let next = match adopt {
            Some(fresh) => {
                let fresh_set = self.tool_set_of((super::super::tool_surface::now_of(ws), crate::cognition::context_streams::activity::of_step(ws)), &fresh, &moves);
                let fresh_leveled = fresh_set.leveled(charge);
                let target = act.rise(id::TOOLS).map_or(leveled.leveled.cost_of(&rungs), |rise| rise.cost); // map_or: no rise keeps this act's cost
                let fresh_levels = fresh_set.levels_of(&fresh_leveled, &fresh_leveled.leveled.reduce(target).rungs);
                let fresh_whole = fresh_set.render(&fresh_set.whole()).1;
                Some((fresh.at_levels(&fresh_set, &fresh_levels).with_demand(fresh_whole), fresh_levels, rise_menu.unwrap_or_else(|| menu.clone()))) // unwrap_or_else: no menu rise keeps this act's menu
            }
            None => {
                let rise_levels = act.rise(id::TOOLS).map(|choice| set.levels_of(&leveled, &choice.rungs));
                (rise_levels.is_some() || rise_menu.is_some()).then(|| {
                    let levels = rise_levels.unwrap_or_else(|| levels.clone()); // unwrap_or_else: only the menu rises
                    (surface.at_levels(&set, &levels).with_demand(demand), levels, rise_menu.unwrap_or_else(|| menu.clone())) // unwrap_or_else: only the verbs rise
                })
            }
        };
        // What the next head adds, measured in ONE place for every head part: the head it renders
        // (system message at its menu, plus its tool surface) against this act's, in the
        // allocation's unit, so a rise of any head consumer is funded before it is adopted.
        let now = charge(Self::framing_cost(&system).saturating_add(sent.tokens));
        let next = next.map(|(surface, levels, next_menu)| {
            let listed = self.registry_listed();
            let growth = charge(self.head_tokens(ws, &listed, &next_menu, &surface)).saturating_sub(now) as usize;
            NextHead { surface, levels, menu: next_menu, listed, growth }
        });
        ToolsChoice { activity, sent, levels, kept, moves, menu, system, next }
    }

    /// What her head costs as it renders: the system message listing `listed` at `menu`, and the tool `surface`.
    fn head_tokens(&self, ws: &Workspace, listed: &[String], menu: &BTreeSet<String>, surface: &SelectedSurface) -> usize {
        let system = self.compose_head(listed, menu, ws.now_ms).stable;
        Self::framing_cost(&system).saturating_add(surface.tokens)
    }

    /// After her view is fitted: the surface this act sends. Her held set goes out at its held
    /// levels unless this act started an epoch of her view that funded her head's next epoch
    /// (`head_funded`): then the next head (her changed moves' set, or her levels risen) is adopted
    /// and held. An act with no held set (the first, or one whose levels were re-chosen) holds what
    /// it sends. Returns the surface, the system message and the head to publish once the act is accepted.
    pub(in super::super) fn prepare_tools(&self, choice: ToolsChoice, refused: bool, head_funded: bool) -> (SelectedSurface, Arc<str>, Option<HeldHead>) {
        let ToolsChoice { activity, sent, levels, kept, moves, menu, system, next } = choice;
        if refused {
            return (sent, system, None);
        }
        let how = if next.is_some() && head_funded {
            HeadSent::Adopted
        } else if kept {
            HeadSent::Kept
        } else {
            HeadSent::Began
        };
        let (sent, levels, menu, listed, moves, system) = match next {
            Some(next) if head_funded => {
                let system = Arc::from(self.compose_head(&next.listed, &next.menu, None).stable);
                (next.surface, next.levels, next.menu, next.listed, moves, system)
            }
            Some(_) if kept => {
                let held = self.held_head(activity).tools;
                let head = held.map(|held| HeldHead { activity, how, tools: ToolsEpoch { waiting: moves, levels, menu, ..held }, sent: Self::sent_as(&system, &sent) });
                return (sent, system, head);
            }
            // her held epoch continues (its menu lists what it listed), or her first one begins (every verb)
            _ => (sent, levels, menu, self.menu_listed(activity), moves, system),
        };
        let epoch = ToolsEpoch { names: self.surface.names_of(&sent), levels, reason: sent.reason, moves, waiting: Vec::new(), menu, listed };
        let head = HeldHead { activity, how, tools: epoch, sent: Self::sent_as(&system, &sent) };
        (sent, system, Some(head))
    }

    /// The head `activity`'s stream holds, from one read: its tool set, and the text it was sent with as two shared
    /// handles. For the act that needs the whole head; a reader of one part uses [`Self::held_tools_of`].
    pub(in super::super) fn held_head(&self, activity: ActivityId) -> KeptHead {
        self.head_of(activity, |head| head.held.again())
    }

    /// Read `activity`'s held tool set in place, under its head's lock: one part of it, never a copy of the head
    /// (Codex's review of 7ace2cedcb).
    pub(in super::super) fn held_tools_of<R>(&self, activity: ActivityId, read: impl FnOnce(Option<&ToolsEpoch>) -> R) -> R {
        self.head_of(activity, |head| read(head.held.tools.as_ref()))
    }

    /// The text an act sends for its head.
    fn sent_as(system: &Arc<str>, surface: &SelectedSurface) -> SentHead {
        let specs = match &surface.specs {
            Some(specs) => Arc::clone(specs),
            None => Arc::from(Vec::new()),
        };
        SentHead { system: Arc::clone(system), specs }
    }

    /// Publish only after the final fit and budget check accept the prompt. A refused fit
    /// has no new tool head to resume, even when its allocation proposed cheaper levels.
    pub(in super::super) fn commit_tools(&self, head: HeldHead) {
        self.publish(head);
    }

    /// Her prompt is handed to the engine behind `head`: it is hers from now, in her epoch and in her checkpoint, not
    /// from when the answer lands. An engine part way through reading it, a restart in the middle of that read, or an
    /// act that failed after prefill is followed by an act that asks for the same head, so what was read is kept
    /// (Aiko, the M5, 2026-12-27: a head turned at 02:27Z was still unanswered at two restarts, each of which asked
    /// for the head before it and threw away 291k and then 166k tokens read of a 900k-token prompt). The head it
    /// replaced is kept until the engine answers or refuses ([`Self::withdraw_tools`]).
    pub(in super::super) fn offer_tools(&self, head: HeldHead) {
        let activity = head.activity;
        let replaced = self.publish(head);
        self.head_of(activity, |stream| stream.replaced = Some(replaced));
    }

    /// The engine refused the prompt sent on `activity`'s stream before holding any of it: the head it was sent behind
    /// was never read, so the one that stream held before it is its head again, as the engine still holds it under it.
    pub(in super::super) fn withdraw_tools(&self, activity: ActivityId) {
        let Some(Replaced { held, kept }) = self.head_of(activity, |stream| stream.replaced.take()) else {
            return; // nothing was offered on this stream since its last answer
        };
        if let (Some(memory), Some(kept)) = (self.working_memory.as_deref(), kept) {
            memory.replace_head(activity, kept);
        }
        self.head_of(activity, |stream| stream.held = held);
    }

    /// The engine answered the prompt `activity`'s head was offered with: the head before it is gone.
    pub(in super::super) fn tools_answered(&self, activity: ActivityId) {
        self.head_of(activity, |stream| stream.replaced = None);
    }

    /// `head` becomes the one its stream's epoch holds and her checkpoint keeps for that stream. Returns what each
    /// held before. No other stream's head is touched: each stream's saved state begins with the text IT was sent.
    fn publish(&self, head: HeldHead) -> Replaced {
        let HeldHead { activity, tools, sent, .. } = head;
        self.head_of(activity, |stream| {
            let kept = self.working_memory.as_deref().map(|memory| memory.replace_head(activity, KeptHead { tools: Some(tools.clone()), sent: Some(sent.shared()) }));
            Replaced { held: std::mem::replace(&mut stream.held, KeptHead { tools: Some(tools), sent: Some(sent) }), kept }
        })
    }
}

/// The head an offered prompt replaced: what her epoch held, and what her checkpoint kept (absent with no working
/// memory to keep one).
pub(in super::super) struct Replaced {
    held: KeptHead,
    kept: Option<KeptHead>,
}

/// One tool as her view names it: its function signature, the JSON line the list at the top shows for a tool (the
/// one mapping serving sends, `request_body::openai_tool`). A hypothesis, not a finding: told as `name: description`
/// and `parameters:` prose, a tail verb was callable (the sampler admits its call, #6468) and no mind opened a call
/// of one in 18 turns that carried one (the M5, 2026-12-19 05:31-05:46Z, 321a4257b4); whether a model calls what it
/// reads as a signature is what the live count says.
fn say_tool(said: &mut String, tool: &crate::ai::types::NativeToolSpec) {
    said.push('\n');
    // boundary: her prompt reads a tool as this JSON, as the list at the top shows it
    said.push_str(&crate::inference::request_body::openai_tool(tool).to_string()); // cold: only for a tool her head does not show as it is now, said once into her view
}

#[cfg(test)]
mod review_growth_tests {
    use super::*;
    use continuum_context::allocation::{allocate, ActClaims, Span};
    use continuum_context::ladder::Leveled;
    use continuum_context::flex::FlexClaim;

    // what this catches (card 21601ad6): a verb on her tail she is never told of in a form she calls. A verb she
    // loaded by asking for its manual was not in this block at all, and the verbs her moves added were said as
    // signature lines no mind called. With the served template's declaration the block is that declaration, for
    // her whole tail; with none, only her moves' verbs are said, as signatures; with no tail nothing is said.
    #[test]
    fn her_tail_is_said_in_the_templates_declaration_when_it_has_one() {
        let spec = |name: &str| crate::ai::types::NativeToolSpec {
            name: name.into(),
            description: String::new(),
            input_schema: crate::ai::types::ToolInputSchema { schema_type: "object".into(), properties: serde_json::json!({}), required: None, definitions: None },
        };
        let hands = |tail: &[&str], riding: usize, declared: Option<&str>| {
            let mut surface = SelectedSurface::none();
            surface.tail = tail.iter().map(|name| spec(name)).collect(); // cold: a test's own tail
            Hands { activity: ActivityId(uuid::Uuid::nil()), at: continuum_base::time::EpochMs::from_millis(0), surface, kept: true, moves: Vec::new(), adopt: None, riding, levels: None, declared: declared.map(Arc::from) }
        };
        let loaded = hands(&["code_record_key"], 0, Some("# Tools\n<tools>\n{\"name\": \"code_record_key\"}\n</tools>")).said();
        assert!(loaded.as_deref().is_some_and(|said| said.ends_with("# Tools\n<tools>\n{\"name\": \"code_record_key\"}\n</tools>")), "a verb she loaded is said in the template's declaration: {loaded:?}");
        assert_eq!(hands(&["code_record_key"], 0, None).said(), None, "with no declaration a loaded verb has its manual alone, as before");
        let moved = hands(&["code_record_key", "work_review"], 1, None).said();
        assert!(moved.as_deref().is_some_and(|said| said.contains("work_review") && !said.contains("code_record_key")), "her moves' verbs keep their signatures: {moved:?}");
        assert_eq!(hands(&[], 0, None).said(), None, "no tail, nothing said");
    }

    // what this catches (card ff072ca1): a turnover on a move that is not the card's deciding one
    // (Aiko and Aris on the M5, 2026-12-16 02:20Z: heartbeat and state verbs re-prefilled 340k-token
    // heads), no turnover when the deciding verb is missing (Atlas: no `work/review`), and a head
    // that turns again and again: for a verb the turnover cannot add, or one it already lists.
    #[test]
    fn only_a_missing_deciding_verb_turns_her_head_over() {
        let names = |v: &[&str]| v.iter().map(|s| (*s).to_string()).collect::<Vec<_>>();
        let head = names(&["code/read", "work/submit", "work/note"]);
        let fresh = names(&["code/read", "work/submit", "work/note", "work/review", "code/github/pr-merge"]);
        assert!(deciding_verb_gained(&head, &names(&["work/review", "work/note"]), &fresh), "a review card without work/review");
        assert!(!deciding_verb_gained(&head, &names(&["work/submit", "work/heartbeat", "work/state"]), &fresh), "her own card: submit held, the rest waits");
        assert!(!deciding_verb_gained(&head, &names(&["work/heartbeat"]), &fresh), "no deciding move, no turnover");
        // the 2026-12-30 case: the review verb's grants arrive with it, and only the verdict decides
        assert!(!deciding_verb_gained(&head, &names(&["code/github/pr-merge"]), &fresh), "a merge verb alone waits for her epoch");
        assert!(deciding_verb_gained(&head, &names(&["code/github/pr-merge", "work/review"]), &fresh), "it joins her head with the verdict it follows");
        // a turnover that would not add the verb buys a re-read and nothing else, at every change of her moves
        assert!(!deciding_verb_gained(&head, &names(&["work/review"]), &head), "her surface does not list it: nothing turns");
        // once her head lists it, holding the card again or beside another turns nothing
        assert!(!deciding_verb_gained(&fresh, &names(&["work/review", "work/heartbeat"]), &fresh), "no second turnover");
    }

    #[test]
    fn review_menu_only_rise_funds_the_rendered_head_growth() {
        let names: Vec<String> = ["code", "work", "chat"].iter().flat_map(|cat|
            ["read", "edit", "write", "search", "status", "list", "send", "submit"].iter()
                .map(move |verb| format!("{cat}/{verb}"))).collect();
        let tools = names.iter().map(|name| crate::ai::types::NativeToolSpec {
            name: name.clone(), description: format!("{name}: does what its name says"),
            input_schema: crate::ai::types::ToolInputSchema {
                schema_type: "object".into(), properties: serde_json::json!({}), required: None, definitions: None,
            },
        }).collect();
        let adapter: std::sync::Arc<dyn crate::ai::adapter::AIProviderAdapter> =
            std::sync::Arc::new(crate::ai::heuristic_adapter::HeuristicInferenceAdapter::new());
        let faculty = LlmDeliberationFaculty::new(uuid::Uuid::new_v4(), "Asha", "You are Asha.", adapter).with_tools(tools);
        let ws = Workspace::new("what changed on the board?");
        let charge = |tokens: usize| tokens as u32;
        let offer = faculty.offer_of(faculty.hands(&ws), &charge);
        let framing = faculty.framing_offer(&ws, offer.names(), None, &charge);
        let floor = framing.leveled.at_limit();
        assert!(floor.cost < framing.leveled.want(), "fixture: menu can rise");
        let window = (framing.leveled.want() + offer.head().leveled.want()) * 2;
        let act = allocate(window, ActClaims { reads: None,
            framing: Head { held: Some(floor.rungs), ..Head::free(framing.leveled.clone()) },
            tools: offer.head(), required: Leveled::default(), newest: continuum_context::allocation::Newest::Absent,
            grounding: Leveled::default(), last_move: Leveled::default(), history: Span::default(),
            reply: FlexClaim { source_id: id::REPLY.into(), priority: 1, floor_tokens: 0, min_tokens: 0, max_tokens: 0, required: false },
            view: Vec::new(),
            view_held: 0,
            price: continuum_context::price::ContextPrice::Unmeasured,
            trained: continuum_context::allocation::TrainedContext::Unreported,
        });
        assert!(act.rise(id::FRAMING).is_some(), "fixture: actual allocator offers menu rise");
        assert!(act.rise(id::TOOLS).is_none(), "fixture: tools stay at same level");
        let choice = faculty.granted_tools(&ws, offer, &framing, &act, &charge);
        let next = choice.next.as_ref().expect("test: menu rise has next head");
        let before = faculty.compose_head(&faculty.menu_listed(crate::cognition::context_streams::activity::of_step(&ws)), &choice.menu, None).stable;
        let after = faculty.compose_head(&next.listed, &next.menu, None).stable;
        let delta = (LlmDeliberationFaculty::framing_cost(&after) + next.surface.tokens)
            .saturating_sub(LlmDeliberationFaculty::framing_cost(&before) + choice.sent.tokens);
        assert!(delta > 0, "fixture: rendered head actually grows");
        assert!(next.growth >= delta, "head funding {} must cover rendered growth {}", next.growth, delta);
    }
}
