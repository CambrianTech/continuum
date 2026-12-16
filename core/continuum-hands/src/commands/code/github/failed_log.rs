//! A failed job's `--log-failed` text as she reads it. GitHub prefixes every line with the job's name, the step's name
//! and a timestamp, and keeps the terminal's colour codes: on the M5 (2026-12-16) that was 149,883 of a 293,722-char
//! log in one `pr-checks` result (1,598 lines, ~95 chars of prefix each), the log Aiko's view still held whole 76 acts
//! after she read it. Here each step is named once, as a heading where it starts, and each line keeps only its text.
//! Nothing she reads is dropped: the job and step are in the heading, and the check's link holds the raw log.

/// `raw` with each step named once and every line's own text, without the repeated columns or colour codes.
pub(super) fn readable(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() / 2);
    let mut step: Option<&str> = None;
    for line in raw.lines() {
        // `job \t step \t text`: the job is the check's own name, already above the log
        let (named, text) = match line.split_once('\t').and_then(|(_job, rest)| rest.split_once('\t')) {
            Some((name, text)) => (Some(name), text),
            None => (None, line),
        };
        if let Some(name) = named.filter(|name| step != Some(*name)) {
            out.push_str("## ");
            out.push_str(name);
            out.push('\n');
            step = Some(name);
        }
        push_uncoloured(&mut out, untimed(text));
        out.push('\n');
    }
    out
}

/// `text` without the timestamp GitHub's runner writes first (`2026-12-14T10:58:09.4068345Z `, after a byte-order mark
/// on a step's first line).
fn untimed(text: &str) -> &str {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text); // unwrap_or: only a step's first line carries the mark
    match text.split_once(' ') {
        Some((stamp, rest)) if is_timestamp(stamp) => rest,
        _ if is_timestamp(text) => "",
        _ => text,
    }
}

/// Whether `token` is an RFC 3339 UTC time as the runner writes it.
fn is_timestamp(token: &str) -> bool {
    let digits = |field: &str| !field.is_empty() && field.bytes().all(|byte| byte.is_ascii_digit());
    let Some((date, clock)) = token.split_once('T') else { return false };
    let Some(clock) = clock.strip_suffix('Z') else { return false };
    date.split('-').count() == 3 && date.split('-').all(digits) && clock.split([':', '.']).all(digits)
}

/// Append `text` without its terminal colour codes: `ESC [ ... final` as the runner sends them, or `^[[ ... final` as
/// they reach a log printed with control characters made visible.
fn push_uncoloured(out: &mut String, text: &str) {
    let mut rest = text;
    while let Some((at, skip)) = rest.find('\u{1b}').map(|at| (at, 1)).into_iter().chain(rest.find("^[").map(|at| (at, 2))).min_by_key(|(at, _)| *at) {
        out.push_str(&rest[..at]);
        let after = &rest[at + skip..];
        rest = match after.strip_prefix('[') {
            Some(code) => match code.find(|c: char| ('@'..='~').contains(&c)) {
                Some(end) => &code[end + 1..],
                None => "",
            },
            None => {
                out.push_str(&rest[at..at + skip]);
                after
            }
        };
    }
    out.push_str(rest);
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: a failed job's log handed to her with GitHub's job, step and timestamp columns on every line
    // and its colour codes (half of a 293,722-char log on the M5, 2026-12-16), or a compaction that drops a line she
    // reads: every line's text survives, each step is named once.
    #[test]
    fn each_step_is_named_once_and_every_line_keeps_its_text() {
        let raw = "lib tests\tcargo test\t\u{feff}2026-12-14T10:58:09.4068345Z \u{1b}[36;1mrunning 3 tests\u{1b}[0m\n\
                   lib tests\tcargo test\t2026-12-14T10:58:10.0000000Z test a ... ok\n\
                   lib tests\tcargo test\t2026-12-14T10:58:11.0000000Z test b ... FAILED\n\
                   lib tests\tPost run\t2026-12-14T10:58:12.0000000Z ^[[31mexit code 101^[[0m\n\
                   a line with no columns\n";
        assert_eq!(
            readable(raw),
            "## cargo test\nrunning 3 tests\ntest a ... ok\ntest b ... FAILED\n## Post run\nexit code 101\na line with no columns\n"
        );
    }
}
