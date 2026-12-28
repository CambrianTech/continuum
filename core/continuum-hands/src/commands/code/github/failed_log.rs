//! A failed job's `--log-failed` text as she reads it. GitHub prefixes every line with the job's name, the step's name
//! and a timestamp, and keeps the terminal's colour codes: on the M5 (2026-12-16) that was 149,883 of a 293,722-char
//! log in one `pr-checks` result (1,598 lines, ~95 chars of prefix each), the log Aiko's view still held whole 76 acts
//! after she read it. Here each step is named once, as a heading where it starts, and each line keeps only its text.
//! Nothing she reads is dropped: the job and step are in the heading, and the check's link holds the raw log.

/// A failed job's log as `detail` asks: why it failed, or every line.
pub(super) fn read(raw: &str, detail: super::pr_head::GithubLogDetail) -> super::pr_head::GithubFailedLogRead {
    use super::pr_head::{GithubFailedLogRead, GithubLogDetail};
    let log = readable(raw);
    match detail {
        GithubLogDetail::Whole => GithubFailedLogRead::Whole { log },
        GithubLogDetail::Failure => match failure(&log) {
            Some(failed) => GithubFailedLogRead::Failure { log: failed, of_lines: log.lines().count() },
            None => GithubFailedLogRead::Whole { log },
        },
    }
}

/// What each step of a `readable` log said of its failure: its heading and the command that failed (the last it ran before the failure), then from the first line
/// where the tool states the failure to the step's end. A 1,597-line log of which 1,189 lines were passing tests said
/// why in its last 15 (Aiko's pr-checks, the M5, 2026-12-16). `None` when no step states one: the log is read whole.
fn failure(log: &str) -> Option<String> {
    let mut out = String::new();
    for step in steps(log) {
        let Some(from) = step.iter().position(|line| states_failure(line)) else { continue };
        out.push_str(step[0]);
        out.push('\n');
        if let Some(command) = step[1..from].iter().rfind(|line| line.starts_with("##[group]Run ")) {
            out.push_str(command);
            out.push('\n');
        }
        for line in &step[from..] {
            out.push_str(line);
            out.push('\n');
        }
    }
    (!out.is_empty()).then_some(out)
}

/// A `readable` log's steps, each from its `## ` heading; lines before the first heading are a step of their own.
fn steps(log: &str) -> Vec<Vec<&str>> {
    let mut steps: Vec<Vec<&str>> = Vec::new();
    for line in log.lines() {
        match steps.last_mut() {
            Some(step) if !line.starts_with("## ") => step.push(line),
            _ => steps.push(vec![line]),
        }
    }
    steps
}

/// Whether `line` is where a tool states its failure: cargo's failure list or result, a compiler error, a panic, or the
/// runner's own error mark.
fn states_failure(line: &str) -> bool {
    let line = line.trim_start();
    line.starts_with("failures:")
        || line.starts_with("test result: FAILED")
        || line.starts_with("error[")
        || line.starts_with("error:")
        || line.starts_with("##[error]")
        || (line.starts_with("thread '") && line.contains("panicked at"))
}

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

    // what this catches: a failed job handed to her as every line it printed (Aiko's 293,722-char log, 1,189 lines of
    // passing tests, the M5, 2026-12-16) when she asked why it failed; or a log whose failure no line states cut to nothing.
    #[test]
    fn a_failure_reads_as_each_steps_command_and_what_it_said_failed() {
        use super::super::pr_head::{GithubFailedLogRead, GithubLogDetail};
        let passing: String = (0..300).map(|i| format!("ci\tcargo test\ttest case_{i} ... ok\n")).collect();
        let raw = format!(
            "ci\tcargo test\t##[group]Run ./setup.sh\nci\tcargo test\t##[group]Run cargo test -p continuum-core --lib\nci\tcargo test\t   Compiling continuum-core\n{passing}\
             ci\tcargo test\tfailures:\nci\tcargo test\tthread 'a::b' panicked at src/a.rs:7:5:\nci\tcargo test\ttest result: FAILED. 300 passed; 1 failed\n\
             ci\tcargo test\t##[error]Process completed with exit code 101.\nci\tPost run\tcleaning up\n"
        );
        let GithubFailedLogRead::Failure { log, of_lines } = read(&raw, GithubLogDetail::Failure) else { panic!("a stated failure reads as one") };
        assert_eq!(
            log,
            "## cargo test\n##[group]Run cargo test -p continuum-core --lib\nfailures:\nthread 'a::b' panicked at src/a.rs:7:5:\n\
             test result: FAILED. 300 passed; 1 failed\n##[error]Process completed with exit code 101.\n"
        );
        assert_eq!(of_lines, readable(&raw).lines().count(), "how much it left out is said");
        assert!(matches!(read(&raw, GithubLogDetail::Whole), GithubFailedLogRead::Whole { log } if log.contains("case_299")), "the whole is one call away");
        assert!(matches!(read("ci\tsetup\tno marker here\n", GithubLogDetail::Failure), GithubFailedLogRead::Whole { .. }), "an unstated failure is never cut");
    }
}
