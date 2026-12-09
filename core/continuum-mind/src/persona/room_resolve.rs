//! ONE place that turns "the room a verb names" into an [`airc_lib::Room`].
//!
//! Joel, 2026-09-05: "You never work in rooms. You just use whatever one of
//! you reuses." Every activity / work verb that means a specific room must
//! address it by id or name; the scope's current-room pointer is the fallback
//! only when nothing was named, never the reason a card or a standing lands
//! somewhere. `activity/archive`, `activity/protect` and `work/create` all
//! resolve through here so the rule has exactly one implementation.

use airc_lib::Airc;

use crate::sdk_codegen::CommandError;

/// Resolve the room a verb names — by id or by name — among the rooms the
/// caller is subscribed to, or the caller's current room when none is named.
///
/// Subscription is the reach: a room the caller is not in has no wall this
/// handle can read or write (the same bound `AircRecipeReader::recipe_posts`
/// states), so an unknown room is refused by name with the rooms that ARE in
/// reach, never silently swapped for the current one.
pub async fn resolve_room(
    airc: &Airc,
    named: Option<&str>,
) -> Result<airc_lib::Room, CommandError> {
    let Some(named) = named.map(str::trim).filter(|s| !s.is_empty()) else {
        return airc.current_room().await.map_err(|source| {
            CommandError::Internal(format!("could not resolve the current room: {source}"))
        });
    };
    let set = airc.subscription_set().await.map_err(|source| {
        CommandError::Internal(format!("subscription set unavailable: {source}"))
    })?;
    let wanted = named.trim_start_matches('#');
    let by_id = uuid::Uuid::parse_str(wanted).ok();
    let mut names = Vec::new();
    let mut rooms = Vec::new();
    for sub in set.all() {
        let room = sub.as_room();
        if room.name == wanted || by_id == Some(room.channel.as_uuid()) {
            return Ok(room);
        }
        names.push(room.name.clone());
        rooms.push(room);
    }
    // A CARD ID WHERE A ROOM GOES (card 7d03cef2): Kimi passed her card's id `db0aa5b2` as
    // work/create's room twice on 2026-10-12 and the refusal never said what she had done. Only an
    // id-shaped name is looked up, on the refusal path, across the boards she can read.
    let lookup = match continuum_base::id_resolve::handle_prefix(wanted) {
        Some(needle) => cards_on_the_boards(airc, &rooms, &needle).await,
        None => CardLookup::default(),
    };
    Err(CommandError::Invalid(not_in_reach(
        named, wanted, &names, &lookup,
    )))
}

/// One card a name matched: its id, title and the room whose board holds it.
struct CardMatch {
    id: String,
    title: String,
    room: String,
}

/// What the card lookup found, and which boards it could NOT read: a match is only unique among
/// the boards actually read (Codex on #4973).
#[derive(Default)]
struct CardLookup {
    matches: Vec<CardMatch>,
    unread: Vec<String>,
}

/// EVERY card on `rooms`' boards whose id starts with `needle`, matched by id_resolve's one rule
/// (BigMama on #4973: short ids have an owner, and a first match could name the wrong card, so
/// the refusal names a card only when exactly one matches, and lists them otherwise). A board that
/// cannot be read is recorded, never skipped silently.
async fn cards_on_the_boards(airc: &Airc, rooms: &[airc_lib::Room], needle: &str) -> CardLookup {
    let mut seen: Vec<(uuid::Uuid, String, String)> = Vec::new();
    let mut unread = Vec::new();
    for room in rooms {
        let Ok(board) = airc.work_board_in(room).await else {
            unread.push(room.name.clone());
            continue;
        };
        for card in board.snapshot().cards.iter() {
            seen.push((
                card.card_id.as_uuid(),
                card.title.clone(),
                room.name.clone(),
            ));
        }
    }
    let ids: Vec<uuid::Uuid> = seen.iter().map(|(id, _, _)| *id).collect();
    let matches = continuum_base::id_resolve::prefix_matches(needle, &ids)
        .into_iter()
        .filter_map(|id| {
            // a card visible from two rooms is one card: its first room names it
            seen.iter()
                .find(|(seen_id, _, _)| *seen_id == id)
                .map(|(id, title, room)| CardMatch {
                    id: id.to_string(),
                    title: title.clone(),
                    room: room.clone(),
                })
        })
        .collect();
    CardLookup { matches, unread }
}

/// PURE: the refusal for a room the caller is not in, leading with the room she most likely
/// meant. Kimi sent `swe-bench` for `#bench-swe-bench-verified-1789170698` three times in an
/// hour (2026-10-06, QA 598de62b): the list held the answer, but nothing pointed at it.
fn not_in_reach(named: &str, wanted: &str, names: &[String], lookup: &CardLookup) -> String {
    let listed = names
        .iter()
        .map(|n| format!("#{n}"))
        .collect::<Vec<_>>()
        .join(", ");
    // Only what the lookup established: an id match, never ownership (BigMama on #4973: Kimi
    // takes a frame's statements as facts).
    let verbs = "the work verbs that act on a card (work/note, work/get, work/state, work/submit) take it as card_id";
    // Unique only among the boards read: with any board unread, a single match is "matches",
    // never "is" (Codex on #4973).
    let unread = if lookup.unread.is_empty() {
        String::new()
    } else {
        format!(
            " (among the boards that could be read; {} could not be)",
            lookup
                .unread
                .iter()
                .map(|n| format!("#{n}"))
                .collect::<Vec<_>>()
                .join(", ")
        )
    };
    match lookup.matches.as_slice() {
        [one] if lookup.unread.is_empty() => {
            return format!(
                "{named:?} is card \"{}\" in #{}, not a room: {verbs}; a room is one of these ({listed})",
                one.title, one.room
            )
        }
        [one] => {
            return format!(
                "{named:?} matches card \"{}\" in #{}{unread}, not a room: {verbs}; a room is one of these ({listed})",
                one.title, one.room
            )
        }
        [] => {}
        many => {
            return format!(
                "{named:?} is the start of {} card ids{unread}, not a room: {}. Pass the full card_id to the work verbs; a room is one of these ({listed})",
                many.len(),
                many.iter().map(|c| format!("{} \"{}\" in #{}", c.id, c.title, c.room)).collect::<Vec<_>>().join("; ")
            )
        }
    }
    let lower = wanted.to_lowercase();
    let containing: Vec<&String> = if lower.len() >= 3 {
        names
            .iter()
            .filter(|n| n.to_lowercase().contains(&lower))
            .collect()
    } else {
        Vec::new() // two letters are inside half the room names: a listing is more honest
    };
    let meant = match containing.as_slice() {
        [one] => Some(format!("did you mean #{one}? ")),
        [] => crate::code::path_security::nearest_name(wanted, names)
            .map(|n| format!("did you mean #{n}? ")),
        many => Some(format!(
            "rooms with {wanted:?} in their name: {}. ",
            many.iter()
                .map(|n| format!("#{n}"))
                .collect::<Vec<_>>()
                .join(", ")
        )),
    };
    format!(
        "room {named:?} is not among the rooms this caller is in: {}name one of these ({listed}), or join it first (room/join)",
        meant.unwrap_or_default()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One local scope subscribed to two rooms — the shape every activity verb
    /// runs in: a pointer on one room, a verb that means another.
    async fn two_room_scope() -> (tempfile::TempDir, Airc) {
        let home = tempfile::tempdir().expect("temp airc home");
        let airc = Airc::open_with_wire_root_for_test(home.path(), home.path())
            .await
            .expect("a local airc scope opens without a daemon");
        airc.join("academy").await.expect("join academy");
        airc.join("widgets").await.expect("join the project room");
        (home, airc)
    }

    // what this catches: the pointer default sneaking back — a verb naming a room
    // by NAME or by ID must get THAT room even while the scope points elsewhere.
    #[tokio::test]
    async fn a_named_room_resolves_by_name_or_id_regardless_of_the_pointer() {
        let (_home, airc) = two_room_scope().await;
        airc.join("academy")
            .await
            .expect("point the scope at academy");
        let current = airc.current_room().await.expect("current room");
        assert_eq!(current.name, "academy", "the pointer stands on academy");

        let by_name = resolve_room(&airc, Some("#widgets"))
            .await
            .expect("by name");
        assert_eq!(by_name.name, "widgets");
        let id = by_name.channel.as_uuid().to_string();
        let by_id = resolve_room(&airc, Some(&id)).await.expect("by id");
        assert_eq!(by_id.channel, by_name.channel);

        let none = resolve_room(&airc, None).await.expect("unnamed = current");
        assert_eq!(
            none.name, "academy",
            "no name given → the caller's current room"
        );
    }

    // what this catches: a room outside the caller's reach silently swapped for
    // the current one. It must be REFUSED, naming what is in reach.
    #[tokio::test]
    async fn a_room_the_caller_is_not_in_is_refused_with_the_rooms_in_reach() {
        let (_home, airc) = two_room_scope().await;
        let err = resolve_room(&airc, Some("somewhere-else"))
            .await
            .expect_err("an unsubscribed room is not resolvable from this handle");
        let text = err.to_string();
        assert!(
            text.contains("somewhere-else"),
            "names the room asked for: {text}"
        );
        assert!(
            text.contains("#academy") && text.contains("#widgets"),
            "names the rooms that ARE in reach: {text}"
        );
    }

    // what this catches: the refusal listing the right room without pointing at it
    // (Kimi's `swe-bench` for the bench room, QA 598de62b). A name she typed that is
    // INSIDE exactly one room's name, or a typo or two off one, is named first; several
    // containing rooms are named together; nothing close names nothing.
    #[test]
    fn a_refused_room_leads_with_the_one_she_meant() {
        let names: Vec<String> = [
            "general",
            "bench-swe-bench-verified-1789170698",
            "bench-humaneval-1789170001",
            "academy",
        ]
        .map(String::from)
        .to_vec();
        let lead = |want: &str| {
            not_in_reach(
                want,
                want.trim_start_matches('#'),
                &names,
                &CardLookup::default(),
            )
        };

        let contained = lead("swe-bench");
        assert!(
            contained.contains("did you mean #bench-swe-bench-verified-1789170698?"),
            "{contained}"
        );
        assert!(
            contained.contains("#general"),
            "still lists every room in reach: {contained}"
        );

        let several = lead("bench");
        assert!(
            several.contains("rooms with \"bench\" in their name: #bench-swe-bench-verified-1789170698, #bench-humaneval-1789170001"),
            "{several}"
        );

        assert!(
            lead("#acadmy").contains("did you mean #academy?"),
            "a typo resolves by edit distance"
        );
        assert!(
            !lead("default").contains("did you mean"),
            "nothing close: no guess"
        );
        assert!(
            !lead("ge").contains("did you mean"),
            "too short to contain-match"
        );
    }

    // what this catches (card 7d03cef2): a card's id passed where a room goes, refused without
    // saying so. Kimi sent her card `db0aa5b2` as work/create's room twice on 2026-10-12 and read
    // only "not among the rooms". One match is named as that card (never as "your" card: the
    // lookup checks ids, not ownership); several matches are all listed, never the first one.
    #[test]
    fn a_card_id_passed_as_a_room_is_named_only_when_it_is_unique() {
        let names: Vec<String> = ["cambriantech", "general"].map(String::from).to_vec();
        let card = |id: &str, title: &str| CardMatch {
            id: id.into(),
            title: title.into(),
            room: "cambriantech".into(),
        };
        let found = |matches: Vec<CardMatch>, unread: &[&str]| CardLookup {
            matches,
            unread: unread.iter().map(|s| s.to_string()).collect(),
        };
        let one = found(
            vec![card(
                "db0aa5b2-9bba-4168-9b6f-df9b66c2270b",
                "wall paging: expand cursor",
            )],
            &[],
        );
        let text = not_in_reach("db0aa5b2", "db0aa5b2", &names, &one);
        assert!(
            text.contains("is card \"wall paging: expand cursor\" in #cambriantech, not a room"),
            "{text}"
        );
        assert!(
            !text.contains("your"),
            "the lookup never checked ownership: {text}"
        );
        assert!(
            text.contains("card_id") && text.contains("work/note"),
            "names the verbs that take a card: {text}"
        );
        assert!(
            text.contains("#cambriantech, #general"),
            "still lists the rooms: {text}"
        );
        let two = found(
            vec![
                card("db0aa5b2-0000-4000-8000-000000000001", "one"),
                card("db0aa5b2-0000-4000-8000-000000000002", "two"),
            ],
            &[],
        );
        let text = not_in_reach("db0aa5b2", "db0aa5b2", &names, &two);
        assert!(text.contains("is the start of 2 card ids"), "{text}");
        assert!(
            text.contains("\"one\"") && text.contains("\"two\""),
            "both are listed, neither is guessed: {text}"
        );
        // One survivor with a board unread is a match among what was read, never an identification.
        let partial = found(
            vec![card(
                "db0aa5b2-9bba-4168-9b6f-df9b66c2270b",
                "wall paging: expand cursor",
            )],
            &["general"],
        );
        let text = not_in_reach("db0aa5b2", "db0aa5b2", &names, &partial);
        assert!(
            text.contains("matches card") && !text.contains("is card"),
            "{text}"
        );
        assert!(
            text.contains("#general could not be"),
            "names the board it could not read: {text}"
        );
        // what decides a lookup is id_resolve's strict handle reading, never a parse of our own
        assert_eq!(
            continuum_base::id_resolve::handle_prefix("db0aa5b2").as_deref(),
            Some("db0aa5b2")
        );
        assert_eq!(
            continuum_base::id_resolve::handle_prefix("academy"),
            None,
            "a room name is never looked up"
        );
        assert_eq!(
            continuum_base::id_resolve::handle_prefix("abc"),
            None,
            "nor a short word"
        );
    }
}
