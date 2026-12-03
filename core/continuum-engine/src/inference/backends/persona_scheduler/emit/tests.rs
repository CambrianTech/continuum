#![cfg(test)]
use super::*;

/// A tokenizer where `<|im_end|>` is the one control token, id 7.
fn control(stop: &str) -> Option<i32> {
    (stop == "<|im_end|>").then_some(7)
}

/// An answer opened with `stops`, sorted by the fake tokenizer.
fn open(stops: &[&str]) -> Open {
    let stops: Vec<String> = stops.iter().map(|stop| stop.to_string()).collect();
    let stops = Stops::of(&stops, control);
    let (sink, _) = tokio::sync::mpsc::unbounded_channel();
    Open { persona: uuid::Uuid::nil(), repeats: Repeats::new(WATCHED_PERIOD), tail: Tail::with_capacity(stops.longest()), sink, stops, cancel: Arc::new(AtomicBool::new(false)), piece: Vec::new() }
}

/// Feed `pieces` (each with its token id); the index of the piece that stopped it, if any.
fn first_stop(open: &mut Open, pieces: &[(&str, i32)]) -> Option<usize> {
    pieces.iter().position(|(piece, token)| {
        open.tail.push(piece.as_bytes());
        open.stopped_by(*token)
    })
}

// what this catches: a text stop that tokenizes across two pieces ("\n\nUs" + "er:") missed
// because each piece is checked alone, or a tail too short to hold it.
#[test]
fn a_text_stop_split_across_two_tokens_is_caught() {
    let mut answer = open(&["\n\nUser:"]);
    let pieces = [("Hello", 100), (" there.", 101), ("\n\nUs", 102), ("er:", 103), (" more", 104)];
    assert_eq!(first_stop(&mut answer, &pieces), Some(3));
}

// what this catches: a control-token stop matched as text, which never fires because its piece
// renders as nothing; and a control token that is not a stop ending the answer.
#[test]
fn a_control_token_stop_fires_on_its_id_even_with_no_text() {
    let mut answer = open(&["<|im_end|>"]);
    assert!(answer.stops.texts.is_empty(), "the control stop is watched by id, never as text");
    assert_eq!(first_stop(&mut answer, &[("Done", 100), ("", 8), ("", 7)]), Some(2), "id 8 is another control token, id 7 the stop");
}

// what this catches: the watched text growing with the answer (the old whole-answer String).
// A long answer with no stop leaves the tail at the longest stop's bytes, and a stop at its very
// end is still seen.
#[test]
fn the_tail_stays_the_longest_stops_size_over_a_long_answer() {
    let mut answer = open(&["</answer>", "STOP"]);
    let capacity = answer.tail.bytes.len();
    assert_eq!(capacity, "</answer>".len());
    for i in 0..100_000 {
        answer.tail.push(if i % 3 == 0 { b"a long piece of text " } else { b"x" });
        assert!(!answer.stopped_by(100));
        assert_eq!(answer.tail.bytes.len(), capacity, "the buffer never grows");
        assert!(answer.tail.len <= capacity);
    }
    answer.tail.push(b"</ans");
    answer.tail.push(b"wer>");
    assert!(answer.stopped_by(101), "a stop at the end of a long answer is still caught");
}

// what this catches: an answer with no stops paying for a tail, or an empty stop ending every
// answer at its first token.
#[test]
fn no_stops_and_empty_stops_hold_no_tail_and_never_stop() {
    let mut answer = open(&["", ""]);
    assert_eq!(answer.tail.bytes.len(), 0);
    assert_eq!(first_stop(&mut answer, &[("anything", 100), ("at all", 101)]), None);
}

/// Feed `tokens`; every repeat reported, as (period, copies).
fn reported(repeats: &mut Repeats, tokens: impl IntoIterator<Item = i32>) -> Vec<(u32, u32)> {
    tokens.into_iter().filter_map(|token| repeats.push(token)).map(|cycle| (cycle.period, cycle.copies())).collect()
}

// what this catches: a looping answer reported at every multiple of its period (10, 15, ...) or on
// every token, so an hours-long loop floods the probe stream. A cycle of five tokens repeated is
// reported at its smallest period only, as its copies double past the first: 3, 5, 9, 17.
#[test]
fn a_loop_is_reported_at_its_own_period_as_its_copies_double() {
    let mut repeats = Repeats::new(64);
    let cycle = [11, 12, 13, 14, 15];
    let lines = reported(&mut repeats, cycle.iter().copied().cycle().take(5 * 17));
    assert_eq!(lines, vec![(5, 3), (5, 5), (5, 9), (5, 17)]);
    assert_eq!(repeats.longest(), Some(Cycle { period: 5, run: 5 * 16 }));
    assert_eq!(repeats.last(5), vec![11, 12, 13, 14, 15], "one copy of the cycle, oldest first");
}

// what this catches: an answer that never repeats read as a loop. Distinct tokens report nothing
// and leave no longest repeat.
#[test]
fn an_answer_that_never_repeats_reports_nothing() {
    let mut repeats = Repeats::new(64);
    assert!(reported(&mut repeats, 0..10_000).is_empty());
    assert_eq!(repeats.longest(), None);
    assert_eq!(repeats.seen(), 10_000);
}

// what this catches: a repeat that varies (a counter in each line, the shape of legitimate code)
// counted as one long loop. Each varying token breaks the run, so only the short exact stretches
// between them are measured.
#[test]
fn a_varying_line_is_not_one_long_loop() {
    let mut repeats = Repeats::new(64);
    let lines = (0..200).flat_map(|i| [21, 22, 1_000 + i, 23]);
    assert!(reported(&mut repeats, lines).is_empty());
    assert!(repeats.longest().is_none_or(|cycle| cycle.copies() < 3), "{:?}", repeats.longest());
}

// what this catches (the M5, 2026-12-03): a 338-token loop's first report lost because a whitespace
// triple doubled on the same token and the shorter period was kept. When two periods double on one
// token, the longer run is reported.
#[test]
fn the_longer_run_is_reported_when_two_periods_double_on_one_token() {
    let mut repeats = Repeats::new(64);
    // a cycle of 8 whose last three tokens are the same (period 1 reaches 3 copies at its end)
    let cycle = [31, 32, 33, 34, 35, 9, 9, 9];
    let lines = reported(&mut repeats, cycle.iter().copied().cycle().take(8 * 3));
    assert!(lines.contains(&(8, 3)), "the cycle of 8 reported at three copies: {lines:?}");
}
