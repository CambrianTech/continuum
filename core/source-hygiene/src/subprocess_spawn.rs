//! **A subprocess is a liability the caller inherits. The count only goes down, and the
//! programs a library already answers for never go up.**
//!
//! 2026-09-12 01:0xZ on the M5: the core's descriptor table filled (a stream re-open
//! storm; see `persona/command_inbound_pump.rs`) and every `Command::new` on the node
//! failed with EBADF at once — the serving lane's `--list-devices` probe, `web/fetch`'s
//! browser, the lane relaunch. Each site reported its own symptom; none said "spawn".
//! Joel, the same hour: *"some AIs forced in random exec and shell stuff where managed
//! service modules belonged, with library calls to airc for example."* Measured that
//! night: 166 spawn sites in this crate, only four files on the managed
//! [`bounded_command`](crate::system_resources::bounded_command); six spawn the `airc`
//! CLI from a process that links airc-lib, seven fork `ps` beside a `sysinfo`
//! dependency, ten run `tar`/`cp` where `std::fs` does the job.
//!
//! # The rule
//!
//! 1. The number of `Command::new(` sites in production code may never rise
//!    (the `spawn_sites` ratchet).
//! 2. For the programs in [`ANSWERED_BY_A_LIBRARY`] — a binary this process already
//!    links, or a question `std`/`sysinfo` answers — the per-program count may never
//!    rise, and each carries the replacement that retires it. New code reaches for the
//!    library; a site that must remain says why on its line.
//! 3. A program whose count reached zero is [`Standing::Retired`]: any new site fails,
//!    judged without a base.
//!
//! A real subprocess (llama-server, git, cargo, a benchmark's own test runner, the
//! browser) is fine — through `bounded_command`, with a bound and a named outcome.
use super::{lexer::split_code_and_comment, SourceFile, SourceRule, Violation};

/// Where a program's spawn count stands: falling toward zero, or already there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Standing {
    /// Sites remain; the count may only fall.
    Falling,
    /// No site remains; any new one fails, on any tree.
    Retired,
}

/// Programs that a library, module, or std already answers for. The replacement is
/// the rule's message, so the site that trips it also says what to write instead.
pub const ANSWERED_BY_A_LIBRARY: &[(&str, Standing, &str)] = &[
    ("airc", Standing::Falling, "airc-lib is linked: Airc::open(scope_home) + current_room() / subscription_set(); the daemon endpoint by its resolver, never by parsing `airc ipc-endpoint`"),
    ("continuum", Standing::Retired, "this IS the core: call the command through CommandExecutor, never re-enter through the CLI"),
    ("gh", Standing::Falling, "GitHub goes through the code/github module's client, never a CLI on PATH"),
    ("curl", Standing::Falling, "the http client (reqwest) is linked; a download is a bounded request, not a shell"),
    ("wget", Standing::Retired, "the http client (reqwest) is linked; a download is a bounded request, not a shell"),
    ("ps", Standing::Falling, "sysinfo is a dependency: System::new_with_specifics + process(pid) for rss/name/parent"),
    ("which", Standing::Falling, "walk PATH in-process: std::env::split_paths(PATH).find(|d| d.join(tool).is_file())"),
    ("tar", Standing::Falling, "the tar crate / std::fs — an archive is not a shell"),
    ("cp", Standing::Falling, "std::fs::copy / a recursive copy helper — a file is not a shell"),
];

/// The program a spawn names, when it names one as a string literal. `Command::new(&bin)`
/// and friends are dynamic and read as `None` — counted in the total, not per program.
pub fn spawned_program(code: &str) -> Option<&str> {
    let i = code.find("Command::new(")? + "Command::new(".len();
    let rest = code[i..].trim_start();
    let lit = rest.strip_prefix('"')?;
    let end = lit.find('"')?;
    Some(&lit[..end])
}

pub struct SubprocessSpawn;

impl SourceRule for SubprocessSpawn {
    fn name(&self) -> &'static str {
        "subprocess-spawn"
    }

    fn check(&self, file: &SourceFile) -> Vec<Violation> {
        let mut out = Vec::new();
        for (line_no, line) in file.production_lines() {
            let (code, _comment) = split_code_and_comment(line);
            if !code.contains("Command::new(") {
                continue;
            }
            out.push(Violation {
                rule: "subprocess-spawn",
                file: file.repo.clone(),
                line: line_no,
                source: code.trim().to_string(),
            });
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scan;

    // what this catches: a new subprocess where a library call belongs — the
    // 2026-09-12 class, where every spawn on the node failed at once and each site
    // reported its own symptom. The total may only fall; the programs a linked
    // library answers for may only fall per program, and the failure names the
    // replacement.
    #[test]
    fn spawn_sites_only_fall_and_library_answered_programs_never_rise() {
        let sites = scan(&[&SubprocessSpawn]);
        let total = sites.len();
        let mut per: std::collections::BTreeMap<&str, Vec<String>> = Default::default();
        for v in &sites {
            if let Some(p) = spawned_program(&v.source) {
                per.entry(p)
                    .or_default()
                    .push(format!("  {}:{}  {}", v.file, v.line, v.source));
            }
        }
        for (program, standing, why) in ANSWERED_BY_A_LIBRARY {
            let found = per.get(program).map_or(&[][..], Vec::as_slice);
            let advice = || {
                format!(
                    "a program a library already answers for gained a spawn site: `{program}` \
                     spawned at {} sites — {why}\n{}",
                    found.len(),
                    found.join("\n")
                )
            };
            match standing {
                Standing::Falling => {
                    crate::ratchet::hold(&format!("spawn:{program}"), found.len(), advice)
                }
                Standing::Retired => {
                    crate::ratchet::zero_count(&format!("spawn:{program}"), found.len(), advice)
                }
            }
        }
        crate::ratchet::hold("spawn_sites", total, || {
            format!(
                "production spawn sites rose to {total}. A subprocess is a liability the caller \
                 inherits (fds, PATH, stdio, a hang) — reach for the library, or route a real \
                 subprocess through system_resources::bounded_command. Newest-looking:\n{}",
                sites
                    .iter()
                    .rev()
                    .take(8)
                    .map(|v| format!("  {}:{}  {}", v.file, v.line, v.source))
                    .collect::<Vec<_>>()
                    .join("\n")
            )
        });
        eprintln!(
            "spawn sites: {total}; by program: {:?}",
            per.iter().map(|(p, v)| (*p, v.len())).collect::<Vec<_>>()
        );
    }

    #[test]
    fn the_program_is_read_from_the_literal_only() {
        assert_eq!(
            spawned_program(r#"let c = Command::new("airc").arg("room");"#),
            Some("airc")
        );
        assert_eq!(
            spawned_program(r#"tokio::process::Command::new( "ps" )"#),
            Some("ps")
        );
        assert_eq!(
            spawned_program("Command::new(&self.bin)"),
            None,
            "dynamic = counted, not named"
        );
        assert_eq!(spawned_program("let x = 1;"), None);
    }
}
