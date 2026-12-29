//! Whether a change to a file only says where things live now.
//!
//! "A touched file leaves with none" is how a ratchet's count reaches zero: whoever next changes a file cleans it.
//! A crate cut changes hundreds of callers by one path each, and cleaning them all would hide the move in a rewrite
//! (#6747: 80 callers, eight ratchets refusing a pure move). So a file whose old and new text are the same once every
//! path is reduced to its last segment, and whose imports bring in the same names, is re-pathed and not touched. The
//! totals hold whatever this answers, so the worst a wrong answer leaves is an old site in a moved caller.
//! One thing the reduction cannot see: two paths that end alike read the same, so `Mode::On` rewritten to
//! `State::On` is a re-path here. That is inside the same worst case.

use std::collections::BTreeSet;

/// One file's text as a re-path cannot change it: its code with every path reduced to its last segment and no
/// whitespace, and the names its imports bring in.
#[derive(Debug, PartialEq, Eq)]
pub struct Shape {
    code: String,
    imported: BTreeSet<String>,
}

/// Whether `old` became `new` by paths alone.
pub fn only_repathed(old: &str, new: &str) -> bool {
    Shape::of(old) == Shape::of(new)
}

impl Shape {
    pub fn of(text: &str) -> Self {
        let (mut code, mut imported, mut import) = (String::new(), BTreeSet::new(), None::<String>);
        for line in text.lines() {
            match &mut import {
                Some(open) => open.push_str(line),
                None if starts_import(line) => import = Some(line.to_owned()),
                None => code.push_str(line),
            }
            if let Some(whole) = import.take_if(|open| open.contains(';')) {
                let (statement, rest) = whole.split_once(';').unwrap_or((whole.as_str(), "")); // unwrap_or: take_if saw the `;`
                leaves(after_use(statement), "", &mut imported);
                code.push_str(rest);
            }
        }
        // an import that never closed is code like any other, so it cannot hide a change
        code.push_str(import.as_deref().unwrap_or("")); // unwrap_or: no unclosed import adds nothing
        Self { code: last_segments(&code), imported }
    }
}

/// A line that opens a `use`, whatever its visibility.
fn starts_import(line: &str) -> bool {
    let line = line.trim_start();
    let line = match line.strip_prefix("pub") {
        Some(rest) => rest.trim_start().strip_prefix('(').and_then(|scoped| scoped.split_once(')')).map_or(rest, |(_, after)| after).trim_start(),
        None => line,
    };
    line.starts_with("use ")
}

/// The tree a `use` statement names, without the keyword.
fn after_use(statement: &str) -> &str {
    statement.split_once("use ").map_or("", |(_, tree)| tree) // map_or: starts_import saw the keyword
}

/// Every name the tree brings in: a leaf's last segment, a rename whole, `self` as the module it stands for.
fn leaves(tree: &str, parent: &str, into: &mut BTreeSet<String>) {
    let (mut depth, mut from) = (0usize, 0usize);
    let bytes = tree.as_bytes();
    for at in 0..=bytes.len() {
        match bytes.get(at) {
            Some(b'{') => depth += 1,
            Some(b'}') => depth = depth.saturating_sub(1),
            Some(b',') | None if depth == 0 => {
                leaf(tree[from..at].trim(), parent, into);
                from = at + 1;
            }
            _ => {}
        }
    }
}

fn leaf(item: &str, parent: &str, into: &mut BTreeSet<String>) {
    match item.split_once('{') {
        Some((head, group)) => {
            let inner = group.rsplit_once('}').map_or(group, |(inner, _)| inner);
            leaves(inner, last(head.trim().trim_end_matches("::")), into);
        }
        None if item.is_empty() => {}
        None if item == "self" => drop(into.insert(parent.to_owned())),
        None => match item.split_once(" as ") {
            Some((path, alias)) => drop(into.insert(format!("{} as {}", last(path.trim()), alias.trim()))),
            None => drop(into.insert(last(item).to_owned())),
        },
    }
}

/// A path's last segment.
fn last(path: &str) -> &str {
    path.rsplit("::").next().map_or(path, str::trim)
}

/// `code` with no whitespace and each `a::b::c` written `c`.
fn last_segments(code: &str) -> String {
    let mut out = String::with_capacity(code.len());
    let mut segment = 0usize; // where the identifier at the end of `out` begins
    let mut chars = code.chars().filter(|c| !c.is_whitespace()).peekable();
    while let Some(c) = chars.next() {
        let named = out.len() > segment;
        if c == ':' && named && chars.peek() == Some(&':') {
            chars.next();
            // `parse::<u8>` keeps its name: only a segment that leads to another one is dropped
            match chars.peek().is_some_and(|next| next.is_alphanumeric() || *next == '_') {
                true => out.truncate(segment),
                false => out.push_str("::"),
            }
            continue;
        }
        out.push(c);
        if !(c.is_alphanumeric() || c == '_') {
            segment = out.len();
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: a crate cut's callers read as touched, so a pure move must clean every file it re-paths
    // (#6747); here an inline path, an import and a regrouped re-export all change crate and nothing else.
    #[test]
    fn a_path_that_only_changed_where_it_points_is_not_a_touch() {
        let old = "use crate::paging::pool::FreesBy;\npub use continuum_kernel::{concurrency, governor,\n    paging, paths};\nfn f() -> FreesBy { crate::system_resources::drives::detect(1) }\n";
        let new = "use continuum_machine::paging::pool::FreesBy;\npub use continuum_kernel::{concurrency, paths};\npub use continuum_machine::{governor, paging};\nfn f() -> FreesBy {\n    continuum_machine::drives::detect(1)\n}\n";
        assert!(only_repathed(old, new));
    }

    // what this catches (Cormac's two cases): a real edit riding in beside a re-path and escaping the cleaning it owes.
    #[test]
    fn a_changed_argument_a_new_import_or_a_dropped_module_is_a_touch() {
        let old = "use a::b::Thing;\nmod kept;\nfn f() { a::go(1, \"x\") }\n";
        assert!(!only_repathed(old, "use a::b::Thing;\nmod kept;\nfn f() { c::go(2, \"x\") }\n"), "an argument");
        assert!(!only_repathed(old, "use a::b::Thing;\nmod kept;\nfn f() { c::go(1, \"y\") }\n"), "a literal");
        assert!(!only_repathed(old, "use c::Thing;\nuse c::Other;\nmod kept;\nfn f() { c::go(1, \"x\") }\n"), "a new name");
        assert!(!only_repathed(old, "use c::Thing as Other;\nmod kept;\nfn f() { c::go(1, \"x\") }\n"), "a rename");
        assert!(!only_repathed(old, "use c::Thing;\nfn f() { c::go(1, \"x\") }\n"), "a module no longer declared");
        assert!(!only_repathed("fn f() { s.parse::<u8>() }\n", "fn f() { s.try_into::<u8>() }\n"), "the name before a turbofish");
        assert!(only_repathed(old, "use c::{d::Thing};\nmod kept;\nfn f() { c::go(1, \"x\") }\n"));
    }

    // what this catches: `self` and nested groups read as different names when a cut regroups an import.
    #[test]
    fn a_group_brings_in_the_same_names_however_it_is_nested() {
        let names = |text: &str| Shape::of(text).imported;
        assert_eq!(names("use a::{b::{self, C}, d as e, f::*};\n"), names("use x::b;\nuse y::b::C;\nuse z::d as e;\nuse w::*;\n"));
        assert_eq!(names("pub(crate) use a::B;\n"), BTreeSet::from(["B".to_owned()]));
    }
}
