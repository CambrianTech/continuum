//! **Tenant neutrality: our own org, repo, and room names never enter production
//! code.**
//!
//! Joel, 2026-09-05: *"god I hope you haven't coded Cambriantech string or continuum
//! rooms or orgs. These are ours only… This is a repo for other people and their orgs
//! and ideas."* Continuum is installed by strangers for THEIR orgs. The org room
//! derives from the checkout's git remote (`airc_lib::JoinContext::from_cwd`), the
//! project room is an activity the user spawns under it, and cards name the repo the
//! user's checkout points at. A literal `CambrianTech` in a code path is a product
//! that only works for us — and the first thing a stranger reads.
//!
//! Ratchet doctrine (same as [`super::unwrap_justification`]): the baseline may only
//! ever go DOWN. The survivors at the day this landed are the product's OWN upstream
//! URLs (the airc installer and the model-card attribution link), which name where
//! the software comes from, not whose org is using it.

use super::{lexer::split_code_and_comment, SourceFile, SourceRule, Violation};

/// The tenant identities that must never appear in production code. Lower-case;
/// matched case-insensitively against CODE (string literals included — a URL is
/// code), never against comments.
const TENANT_TOKENS: &[&str] = &["cambriantech", "joel"];

pub struct NoTenantIdentityInProduction;

impl SourceRule for NoTenantIdentityInProduction {
    fn name(&self) -> &'static str {
        "no_tenant_identity_in_production_code"
    }

    fn check(&self, file: &SourceFile) -> Vec<Violation> {
        // The guard's own token table is the one legitimate place for the word.
        if file.rel == "source_hygiene/tenant_neutrality.rs" {
            return Vec::new();
        }
        file.production_lines()
            .filter(|(_, l)| {
                let (code, _comment) = split_code_and_comment(l);
                let lower = code.to_ascii_lowercase();
                TENANT_TOKENS.iter().any(|t| lower.contains(t))
            })
            .map(|(line, l)| Violation {
                rule: self.name(),
                file: file.repo.clone(),
                line,
                source: l.trim().to_string(),
            })
            .collect()
    }
}

/// **Machine neutrality: a real user's home directory never enters the tree — test
/// fixtures included.**
///
/// Joel, 2026-09-18: *"No hard coding to this machine's characteristics. I'd look
/// for 'joelt' user string."* The drive-resolver test had `C:\Users\joelt\.continuum`
/// as its fixture home — the box it was written on, not a placeholder. Test code is
/// where this lands, because a fixture is the one place a developer types a path
/// they can see; so unlike [`NoTenantIdentityInProduction`] this rule reads the WHOLE
/// file. A home path is matched as a PATH (`/Users/<name>`, `C:\Users\<name>`,
/// `/home/<name>`), not as the bare word — a chat fixture speaking as "joel" is a
/// name in a transcript, not a machine characteristic.
///
/// Baseline is ZERO: there is no product reason to name a real home.
pub struct NoRealUserHomePathAnywhere;

impl NoRealUserHomePathAnywhere {
    /// A home-directory path whose user component is one of ours, in either
    /// separator spelling. Backslashes are folded to `/` (a Rust literal doubles
    /// them, so `C:\\Users\\joelt` reads as `c://users//joelt`) and runs collapsed.
    fn names_a_real_home(code: &str) -> bool {
        let mut folded = code.to_ascii_lowercase().replace('\\', "/");
        while folded.contains("//") {
            folded = folded.replace("//", "/");
        }
        TENANT_TOKENS.iter().any(|t| {
            folded.contains(&format!("users/{t}")) || folded.contains(&format!("home/{t}"))
        })
    }
}

impl SourceRule for NoRealUserHomePathAnywhere {
    fn name(&self) -> &'static str {
        "no_real_user_home_path_anywhere"
    }

    fn check(&self, file: &SourceFile) -> Vec<Violation> {
        if file.rel == "source_hygiene/tenant_neutrality.rs" {
            return Vec::new();
        }
        file.raw
            .lines()
            .enumerate()
            .filter(|(_, l)| {
                let (code, _comment) = split_code_and_comment(l);
                Self::names_a_real_home(code)
            })
            .map(|(i, l)| Violation {
                rule: self.name(),
                file: file.repo.clone(),
                line: i + 1,
                source: l.trim().to_string(),
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scan;

    // what this catches: a developer's own home path typed into a fixture (the
    // `C:\Users\joelt` drive-resolver test, 2026-09-18) — the tree describing the
    // box it was written on. Use a placeholder user (`someone`, `alice`).
    #[test]
    fn no_real_user_home_path_anywhere_in_the_tree() {
        let violations = scan(&[&NoRealUserHomePathAnywhere]);
        assert!(
            violations.is_empty(),
            "the tree names a real user's home directory — this is a repo for other people's machines.\nOffenders:\n{}",
            violations
                .iter()
                .map(|v| format!("  {}:{} — {}", v.file, v.line, v.source))
                .collect::<Vec<_>>()
                .join("\n")
        );
    }

    // what this catches: the home-path predicate erring in either direction — a
    // path under our user in either separator spelling is a violation; a chat
    // fixture that merely speaks as "joel" is not, and neither is a placeholder home.
    #[test]
    fn home_path_predicate_matches_paths_not_names() {
        let rule = NoRealUserHomePathAnywhere;
        let win = SourceFile::for_test(
            "x/y.rs",
            r#"    let home = Path::new("C:\\Users\\joelt\\.continuum");"#,
        );
        let mac = SourceFile::for_test(
            "x/y.rs",
            r#"    is_not_speech("the file is at /users/joel/x.rs");"#,
        );
        let linux = SourceFile::for_test("x/y.rs", r#"    let p = "/home/joelt/.airc";"#);
        let speaker = SourceFile::for_test("x/y.rs", r#"    let line = "Joel: morning all";"#);
        let placeholder = SourceFile::for_test(
            "x/y.rs",
            r#"    let home = Path::new("C:\\Users\\someone\\.continuum");"#,
        );
        let prose = SourceFile::for_test(
            "x/y.rs",
            "    // measured under C:\\Users\\joelt on BigMama",
        );
        assert_eq!(
            rule.check(&win).len(),
            1,
            "a Windows home path under our user"
        );
        assert_eq!(
            rule.check(&mac).len(),
            1,
            "a macOS home path under our user, in a test string"
        );
        assert_eq!(
            rule.check(&linux).len(),
            1,
            "a Linux home path under our user"
        );
        assert_eq!(
            rule.check(&speaker).len(),
            0,
            "a transcript speaker is a name, not a machine"
        );
        assert_eq!(
            rule.check(&placeholder).len(),
            0,
            "a placeholder user is the point"
        );
        assert_eq!(rule.check(&prose).len(), 0, "a comment is provenance");
    }

    // what this catches: our org name creeping into a code path — a default room,
    // a repo key, an example the runtime actually uses. If this fails on your
    // change: derive the identity (git remote, spawned activity, the user's
    // checkout) or use a placeholder (`owner/name`, `your-org`).
    #[test]
    fn tenant_identity_in_production_code_never_rises() {
        let violations = scan(&[&NoTenantIdentityInProduction]);
        crate::ratchet::hold_sites(
            "tenant_lines",
            &violations,
            crate::ratchet::Touched::EndsClean,
            || {
                format!(
                    "production lines naming our own org rose to {}.\n\
             This repo is for other people and their orgs: derive the identity from the \
             git remote or the spawned activity, never a literal.\nOffenders:\n{}",
                    violations.len(),
                    violations
                        .iter()
                        .map(|v| format!("  {}:{} — {}", v.file, v.line, v.source))
                        .collect::<Vec<_>>()
                        .join("\n")
                )
            },
        );
    }

    // what this catches: the predicate erring in either direction — a comment
    // quoting the name is prose, a string literal carrying it is code.
    #[test]
    fn predicate_matches_code_not_prose() {
        let rule = NoTenantIdentityInProduction;
        let code = SourceFile::for_test("x/y.rs", r#"    let repo = "CambrianTech/thing";"#);
        let prose = SourceFile::for_test("x/y.rs", "    // CambrianTech is where this came from");
        let mixed = SourceFile::for_test("x/y.rs", r#"    let a = 1; // e.g. cambriantech"#);
        assert_eq!(
            rule.check(&code).len(),
            1,
            "a literal in code is a violation"
        );
        assert_eq!(rule.check(&prose).len(), 0, "a comment is prose");
        assert_eq!(
            rule.check(&mixed).len(),
            0,
            "the name in a trailing comment is prose"
        );
    }
}
