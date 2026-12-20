//! pin-fresh-parse — stage 1 of tools/scripts/check-airc-pin-fresh.sh (card d892271b).
//!
//! Parses Cargo.toml and Cargo.lock as TOML (the `toml` crate this tool already depends on)
//! and prints exactly one line, PIN=<rev>, when the airc pins are well-formed:
//!   * every git dependency whose URL is the airc repository is a pin — name-, package- and
//!     key-order-independent: Cargo resolves it to the PACKAGE named by `package =` (else the
//!     dependency key), which is what Cargo.lock names it, so classification and lock matching
//!     run on that resolved name; an airc-* NAMED dep resolving from anywhere else (fork
//!     pointer, registry shadow — bare string OR table spec) fails loudly instead of being
//!     measured; path deps and workspace inheritance are exempt;
//!   * all pins resolve from ONE rev;
//!   * every pin's Cargo.lock source agrees with the manifest: git+<airc-url>?rev=<the very
//!     rev> AND its #fragment — the resolved commit. Real locks carry the full 40-hex one, so
//!     a missing or differing fragment is a hand-edited or stale lock, not a pass (Codex's
//!     second round on #6412: stripping it would have let ?rev=correct#different through);
//!   * no package NAMED airc-* in the lock resolves from another repository — an alias at a
//!     fork URL fails even when the manifest's own pins are clean, and anything resolved FROM
//!     the airc repo must sit on the single pin.
//! Any contract violation prints `pin-fresh-parse: <reason>` and exits 2. A ratchet that
//! cannot look must say so: this bin never passes a file it did not fully read.

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::process::exit;
use toml::map::Map;

fn fail(msg: &str) -> ! {
    eprintln!("pin-fresh-parse: {msg}");
    exit(2);
}

/// Compare repositories by host + path, case-insensitively, tolerating a trailing `.git`.
/// (No `url` crate: the manifest-gen dep surface stays serde+toml only.)
fn norm(url: &str) -> String {
    let u = url.trim();
    let rest = match u.split_once("://") {
        Some((_, r)) => r,
        None => u,
    };
    let (host, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    let mut p = path.trim_end_matches('/').to_lowercase();
    if p.ends_with(".git") {
        p.truncate(p.len() - 4);
    }
    format!("{}/{}", host.to_lowercase(), p)
}

fn read_toml(path: &str) -> toml::Value {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) => fail(&format!("cannot read {path}: {e}")),
    };
    match toml::from_str::<toml::Value>(&text) {
        Ok(v) => v,
        Err(e) => fail(&format!("parse error in {path}:\n{e}")),
    }
}

/// Dependency tables a git pin may live in. continuum keeps its airc pins under
/// [workspace.dependencies]; members inherit from there (an inheriting entry carries no git
/// URL and contributes nothing), so scanning every dep table sees each declared pin once.
fn dep_tables(man: &toml::Value) -> Vec<(String, &Map<String, toml::Value>)> {
    let mut out = Vec::new();
    for key in ["dependencies", "dev-dependencies", "build-dependencies"] {
        if let Some(t) = man.get(key).and_then(|v| v.as_table()) {
            out.push((format!("[{key}]"), t));
        }
    }
    if let Some(ws) = man.get("workspace").and_then(|v| v.as_table()) {
        if let Some(t) = ws.get("dependencies").and_then(|v| v.as_table()) {
            out.push((String::from("[workspace.dependencies]"), t));
        }
    }
    if let Some(targ) = man.get("target").and_then(|v| v.as_table()) {
        for (tname, tv) in targ.iter() {
            if let Some(tv) = tv.as_table() {
                for key in ["dependencies", "dev-dependencies", "build-dependencies"] {
                    if let Some(t) = tv.get(key).and_then(|v| v.as_table()) {
                        out.push((format!("[target.{tname}.{key}]"), t));
                    }
                }
            }
        }
    }
    out
}

/// Split `git+<url>?rev=<sha>[#<fragment>]` into (url, rev-lowercased, fragment).
fn parse_lock_source(src: &str, name: &str) -> (String, String, Option<String>) {
    let rest = match src.strip_prefix("git+") {
        Some(r) => r,
        None => fail(&format!(
            "Cargo.lock source for {name} is {src:?}, not a git+<airc-url>?rev=<sha>[#<fragment>] line — the pin did not resolve from airc"
        )),
    };
    let (url_part, query) = match rest.split_once('?') {
        Some((u, q)) => (u.to_string(), q),
        None => fail(&format!(
            "Cargo.lock source for {name} ({src:?}) carries no ?rev= query — a git dep without a rev parameter is not what the single-rev contract resolves to"
        )),
    };
    let (params, frag) = match query.split_once('#') {
        Some((p, f)) => (p.to_string(), Some(f.to_string())),
        None => (query.to_string(), None),
    };
    let mut rev = String::new();
    for kv in params.split('&') {
        if let Some(v) = kv.strip_prefix("rev=") {
            rev = v.trim().to_lowercase();
        }
    }
    if rev.len() < 7 {
        fail(&format!(
            "Cargo.lock source for {name} ({src:?}) has no usable rev= parameter — the pin did not resolve from a pinned commit"
        ));
    }
    (url_part, rev, frag)
}

/// The #fragment IS the resolved commit. Real locks carry the full 40-hex one; it must equal
/// the manifest's rev exactly — missing or different is a hand-edited or stale lock.
fn check_fragment(name: &str, src: &str, frag: Option<&str>, want: &str) {
    match frag {
        None => fail(&format!(
            "Cargo.lock source for {name} ({src:?}) has no #fragment — the resolved commit is part of this contract (real locks carry the full 40-hex one); a missing fragment means hand-edited or stale lock"
        )),
        Some(f) if f.to_lowercase() != want => fail(&format!(
            "Cargo.lock source for {name}: #fragment {f} differs from pinned rev {want} — the resolved commit is not what the manifest declares; re-resolve against canary (a stripped or swapped fragment must never read as fresh)"
        )),
        Some(_) => {}
    }
}

fn main() {
    let mut args = std::env::args().skip(1);
    let usage = "usage: pin-fresh-parse <Cargo.toml> <Cargo.lock> (AIRC_REPO_URL names the canonical repository)";
    let manifest_path = match args.next() {
        Some(a) => a,
        None => fail(usage),
    };
    let lock_path = match args.next() {
        Some(a) => a,
        None => fail(usage),
    };
    if args.next().is_some() {
        fail(usage);
    }
    let canonical = match std::env::var("AIRC_REPO_URL") {
        Ok(v) => v,
        Err(_) => "https://github.com/CambrianTech/airc".to_string(),
    };
    let cn = norm(&canonical);

    // ---- manifest: who declares what ------------------------------------------------------
    let man = read_toml(&manifest_path);
    let mut pins: Vec<(String, String)> = Vec::new(); // (name, rev-lowercased)
    for (tname, table) in dep_tables(&man) {
        for (name, spec) in table.iter() {
            // Cargo resolves a dependency to its PACKAGE — spec.package if present, else the key;
            // that is the name Cargo.lock carries. Classification and lock matching must run on
            // it, not the manifest key (Codex's third hold on #6412: a valid rename such as
            // chat = { package = "airc-lib", ... } looked up as "chat" in the lock would fail).
            let pkg_name = spec
                .get("package")
                .and_then(|v| v.as_str())
                .map(str::to_string)
                .unwrap_or_else(|| name.clone());
            if let Some(git) = spec.get("git").and_then(|v| v.as_str()) {
                if norm(git) != cn {
                    if pkg_name.starts_with("airc-") {
                        fail(&format!(
                            "[{tname}] {name} (package {pkg_name}) resolves from {git}, not the airc repository ({canonical}) — an airc-* named dependency must resolve from airc; re-pin it to canary tip or remove the fork pointer, this ratchet refuses to measure what it cannot see"
                        ));
                    }
                    continue; // an unrelated git dependency: not an airc pin
                }
                let rev = spec
                    .get("rev")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_lowercase();
                if rev.len() < 7 {
                    fail(&format!(
                        "[{tname}] {name} is a git pin without rev = \"<sha>\" — branch/tag pinning is not what the single-rev contract allows (all pins resolve from one rev)"
                    ));
                }
                pins.push((pkg_name, rev));
            } else {
                // Not a git dep. A registry-sourced dependency whose PACKAGE is named like an
                // airc crate shadows the git pin in EITHER manifest shape — bare string
                // (airc-core = "1.0") or table spec (chat = { package = "airc-lib", version =
                // "1" }); Codex's fourth hold on #6412: an is_str-only check let the table form
                // through, and nothing downstream sees it (the lock pass only judges git+ lines).
                // Two legitimate shapes are exempt: path deps (local workspace crates such as
                // airc-test-fixtures) and workspace inheritance entries (`foo.workspace = true`
                // — no source declared here; the real spec is scanned where it lives).
                let has_path = spec.get("path").and_then(|v| v.as_str()).is_some();
                let inherits = spec.get("workspace").and_then(|v| v.as_bool()) == Some(true);
                if !has_path && !inherits && pkg_name.starts_with("airc-") {
                    fail(&format!(
                        "[{tname}] {name} (package {pkg_name}) is registry-sourced, not a git pin from the airc repository — an airc-* named package must resolve from airc at the single rev; a published crate with that name would shadow the git pin (path deps and workspace inheritance are exempt)"
                    ));
                }
            }
        }
    }

    if pins.is_empty() {
        fail(&format!(
            "no git-pinned airc crates found in {manifest_path} — this ratchet is out of sync with the manifest, and a gate that silently passes when its subject disappears is worse than no gate (36e8fdd6 class). If the airc deps moved tables or became path deps, update pin-fresh-parse"
        ));
    }

    let mut distinct: Vec<String> = pins.iter().map(|(_, r)| r.clone()).collect();
    distinct.sort();
    distinct.dedup();
    if distinct.len() > 1 {
        fail(&format!(
            "mixed pins: {} dependencies resolve from {} distinct airc revs ({}) — all airc-* crates must resolve from ONE rev; bump or fix them together",
            pins.len(),
            distinct.len(),
            distinct.join(" ")
        ));
    }
    let pin = &pins[0].1;

    // ---- lock: the resolution agrees with the declaration ---------------------------------
    let lock = read_toml(&lock_path);
    let pkgs: Vec<(&str, &toml::Value)> = match lock.get("package").and_then(|v| v.as_array()) {
        Some(arr) => arr
            .iter()
            .filter_map(|p| p.get("name").and_then(|n| n.as_str()).map(|n| (n, p)))
            .collect(),
        None => fail(&format!(
            "Cargo.lock at {lock_path} has no [[package]] entries — the ratchet verifies that the pins RESOLVED from airc; a lock without packages is a failure to report, never a pass"
        )),
    };

    for (name, rev) in &pins {
        let pkg = match pkgs.iter().find(|(pn, _)| *pn == name.as_str()) {
            Some((_, p)) => *p,
            None => fail(&format!(
                "Cargo.lock has no [[package]] entry for {name} — the lock does not reflect the manifest; it is stale or hand-edited"
            )),
        };
        let src = match pkg.get("source").and_then(|v| v.as_str()) {
            Some(s) => s,
            None => fail(&format!(
                "Cargo.lock [[package]] {name} carries no source line — a git pin resolved to nothing resolvable; refresh the lock or fix the pin"
            )),
        };
        let (lurl, lrev, frag) = parse_lock_source(src, name);
        if norm(&lurl) != cn {
            fail(&format!(
                "Cargo.lock resolved {name} from {lurl}, not the airc repository ({canonical}) — even at a matching SHA that is a different codebase; re-resolve against canary"
            ));
        }
        if lrev != *rev {
            fail(&format!(
                "Cargo.lock disagrees with Cargo.toml on {name}: lock source carries rev={lrev} but the manifest pins {rev} — refresh the lock or fix the pin; a declaration and a resolution that differ is exactly what the old text-matching ratchet could not see"
            ));
        }
        check_fragment(name, src, frag.as_deref(), rev);
    }

    // Global scan: an alias at a fork URL fails even when the manifest's own pins are clean,
    // and anything resolved FROM the airc repo must sit on the single pin (a renamed dep or a
    // stray entry at another rev cannot hide behind its name).
    for (pn, pkg) in &pkgs {
        let src = match pkg.get("source").and_then(|v| v.as_str()) {
            Some(s) if s.starts_with("git+") => s,
            _ => continue, // registry or path package: not a git pointer this ratchet judges
        };
        let rest = &src[4..];
        let url_part = match rest.split_once('?') {
            Some((u, _)) => u.to_string(),
            None => rest.to_string(),
        };
        if norm(&url_part) == cn {
            let (_, lrev, frag) = parse_lock_source(src, pn);
            if lrev != *pin {
                fail(&format!(
                    "Cargo.lock package {pn} resolves from the airc repository at rev={lrev}, but continuum pins {pin} — every resolution from airc must sit on the single pin"
                ));
            }
            check_fragment(pn, src, frag.as_deref(), pin);
        } else if pn.starts_with("airc-") {
            fail(&format!(
                "Cargo.lock package {pn} (an airc-* named dependency) resolves from {url_part}, not the airc repository ({canonical}) — a fork pointer at resolution level; re-resolve against canary"
            ));
        }
    }

    println!("PIN={pin}");
}
