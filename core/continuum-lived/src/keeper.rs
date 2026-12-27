//! Who writes her book: every turn of hers that ends goes to its stream's chain, or ends it.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use uuid::Uuid;

use crate::book::{Book, BookError, Chain, Kept, Origin, Turn};

/// What she was sent in a turn, as the engine says it.
#[derive(Debug, Clone)]
pub enum Sent {
    /// Her whole prompt.
    Whole(Arc<[i32]>),
    /// What follows `generation` of hers: her prompt is all her stream held as that one ended, then this.
    After { generation: Uuid, tail: Arc<[i32]> },
    /// Her prompt is not all ids (an image's rows are none), or they were not said: nothing after it is known either.
    Unsaid,
}

/// A turn of hers that ended.
#[derive(Debug, Clone)]
pub struct Ended {
    pub stream: Uuid,
    pub generation: Uuid,
    pub sent: Sent,
    pub wrote: Arc<[i32]>,
    /// Her whole prompt's tokens, and what her stream held as the turn ended, as the engine counted them.
    pub prompt_tokens: u64,
    pub held: u64,
    pub origin: Origin,
}

/// Why a turn is not in her book. Her stream has no chain from there until a whole prompt begins one.
#[derive(Debug, thiserror::Error)]
pub enum NotKept {
    #[error("her prompt was not said in ids")]
    Unsaid,
    #[error("it follows a turn her book does not end with")]
    Unfollowed,
    #[error("the engine counted {counted} prompt tokens and {said} were said")]
    Counted { counted: u64, said: u64 },
    #[error(transparent)]
    Book(#[from] BookError),
}

/// One stream's chain, and the generation it ends with.
struct Open {
    chain: Chain,
    ends_with: Uuid,
}

/// The one writer of one mind's book.
pub struct Keeper {
    book: Book,
    open: HashMap<Uuid, Open>,
}

impl Keeper {
    pub fn new(book: Book) -> Self {
        Self { book, open: HashMap::new() }
    }

    /// After a restart: `stream` holds `ids`, and the last turn it answered is `generation`. Whether its chain goes on.
    pub fn restored(&mut self, stream: Uuid, generation: Uuid, ids: &[i32]) -> Result<bool, BookError> {
        self.open.remove(&stream);
        let Some(chain) = self.book.resume(stream, generation, ids)? else { return Ok(false) };
        self.open.insert(stream, Open { chain, ends_with: generation });
        Ok(true)
    }

    /// Keep a turn: on disk when this returns. One that is not kept ends its stream's chain.
    pub fn ended(&mut self, turn: &Ended) -> Result<Kept, NotKept> {
        // taken out: whatever refuses the turn below, no later one is laid over a chain that lacks it
        let before = self.open.remove(&turn.stream);
        let (chain, kept) = match &turn.sent {
            Sent::Unsaid => return Err(NotKept::Unsaid),
            Sent::Whole(ids) => self.book.begin(turn.stream, laid(turn, ids)?)?,
            Sent::After { generation, tail } => match before {
                Some(open) if open.ends_with == *generation => open.chain.append(laid(turn, tail)?)?,
                Some(_) | None => return Err(NotKept::Unfollowed),
            },
        };
        self.open.insert(turn.stream, Open { chain, ends_with: turn.generation });
        Ok(kept)
    }

    /// [`Book::let_go`]: the files no lesson in `named` names, but for what a chain, a turn just kept or a next turn needs.
    pub fn let_go(&self, named: &HashSet<Uuid>) -> Result<usize, BookError> {
        self.book.let_go(named)
    }
}

/// `turn` where its `sent` ids lie: they end where the engine counted her prompt's end.
fn laid<'a>(turn: &'a Ended, sent: &'a [i32]) -> Result<Turn<'a>, NotKept> {
    let said = sent.len() as u64; // usize to u64: lossless on every target we build
    let miscounted = NotKept::Counted { counted: turn.prompt_tokens, said };
    if matches!(turn.sent, Sent::Whole(_)) && said != turn.prompt_tokens {
        return Err(miscounted);
    }
    let first = turn.prompt_tokens.checked_sub(said).ok_or(miscounted)?;
    Ok(Turn { generation: turn.generation, first, sent, wrote: &turn.wrote, held: turn.held, origin: turn.origin })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::book::tests::book;

    type Done = Result<(), Box<dyn std::error::Error>>;
    const STREAM: Uuid = Uuid::from_u128(7);

    fn whole(generation: u128, ids: &[i32], origin: Origin) -> Ended {
        let prompt = ids.len() as u64;
        Ended { stream: STREAM, generation: Uuid::from_u128(generation), sent: Sent::Whole(ids.into()), wrote: [70, 71].into(), prompt_tokens: prompt, held: prompt + 2, origin }
    }

    fn after(generation: u128, before: u128, held: u64, tail: &[i32]) -> Ended {
        let prompt = held + tail.len() as u64;
        let sent = Sent::After { generation: Uuid::from_u128(before), tail: tail.into() };
        Ended { stream: STREAM, generation: Uuid::from_u128(generation), sent, wrote: [80].into(), prompt_tokens: prompt, held: prompt + 1, origin: Origin::Open }
    }

    // what this catches (Codex): a private block of an earlier turn reaching a lesson through a later public one, whose own
    // prompt says nothing of it; the same after a restart; and a mind who never again has a lesson because of one thought.
    #[test]
    fn what_was_hers_alone_stays_so_for_every_later_turn_until_a_whole_prompt() -> Done {
        let (_root, book) = book()?;
        let (first, restarted) = (book.clone(), book.clone());
        let mut keeper = Keeper::new(first);
        let open = keeper.ended(&whole(1, &[1, 2, 3], Origin::Open))?;
        assert!(!open.alone && book.read(&open.passage).is_ok());
        let thought = keeper.ended(&whole(2, &[1, 2, 666], Origin::HersAlone))?;
        let public = keeper.ended(&after(3, 2, 5, &[4]))?;
        for kept in [&thought, &public] {
            assert!(kept.alone && matches!(book.read(&kept.passage), Err(BookError::HersAlone)), "{kept:?}");
        }
        let mut keeper = Keeper::new(restarted);
        assert!(keeper.restored(STREAM, Uuid::from_u128(3), &[1, 2, 666, 70, 71, 4, 80])?);
        let later = keeper.ended(&after(4, 3, 7, &[5]))?;
        assert!(later.alone && matches!(book.read(&later.passage), Err(BookError::HersAlone)));
        let anew = keeper.ended(&whole(5, &[1, 2, 3], Origin::Open))?;
        assert!(!anew.alone && book.read(&anew.passage)?[..] == [1, 2, 3, 70, 71]);
        Ok(())
    }

    // what this catches (Codex, a676ca72c2): a private turn the core stopped before writing, or inside writing, whose stream
    // holds the very ids the open turn before it left. Going on from those ids alone names that open turn as the private one,
    // and every later turn reads back as open.
    #[test]
    fn a_chain_goes_on_only_from_the_turn_her_stream_ended_with() -> Done {
        let held = [1, 2, 3, 70, 71];
        let (_root, book) = book()?;
        let (first, restarted, cut) = (book.clone(), book.clone(), book.clone());
        let mut keeper = Keeper::new(first);
        let open = keeper.ended(&whole(1, &[1, 2, 3], Origin::Open))?;
        let mut keeper = Keeper::new(restarted);
        assert!(!keeper.restored(STREAM, Uuid::from_u128(2), &held)?, "the ids are the same, the turn is not");
        assert!(matches!(keeper.ended(&after(3, 2, 5, &[4])), Err(NotKept::Unfollowed)));
        crate::book::tests::cut_short(&book, &open.passage)?;
        let mut keeper = Keeper::new(cut);
        assert!(!keeper.restored(STREAM, Uuid::from_u128(2), &held)?, "nor with its frame begun and never finished");
        assert!(keeper.restored(STREAM, Uuid::from_u128(1), &held)?, "the turn that is there");
        Ok(())
    }

    // what this catches: a turn laid over one that is missing (an image's, a dropped one, another stream's), so a lesson
    // is a conversation with a hole in it.
    #[test]
    fn a_turn_after_one_her_book_lacks_waits_for_a_whole_prompt() -> Done {
        let (_root, book) = book()?;
        let mut keeper = Keeper::new(book);
        assert!(matches!(keeper.ended(&after(2, 1, 5, &[4])), Err(NotKept::Unfollowed)), "nothing before it");
        keeper.ended(&whole(1, &[1, 2, 3], Origin::Open))?;
        assert!(matches!(keeper.ended(&Ended { sent: Sent::Unsaid, ..after(2, 1, 5, &[4]) }), Err(NotKept::Unsaid)));
        assert!(matches!(keeper.ended(&after(3, 2, 6, &[4])), Err(NotKept::Unfollowed)), "after an image");
        keeper.ended(&whole(4, &[1, 2, 3], Origin::Open))?;
        assert!(matches!(keeper.ended(&after(6, 5, 5, &[4])), Err(NotKept::Unfollowed)), "after a turn never said");
        keeper.ended(&whole(7, &[1, 2, 3], Origin::Open))?;
        assert!(matches!(keeper.ended(&after(8, 7, 4, &[4])), Err(NotKept::Book(BookError::Unchained { held: 5, first: 4 }))), "rewound");
        assert!(matches!(keeper.ended(&Ended { prompt_tokens: 9, ..whole(9, &[1, 2, 3], Origin::Open) }), Err(NotKept::Counted { counted: 9, said: 3 })));
        Ok(())
    }
}
