//! **No encode inside the node** (NATIVE-FRAME-TRANSPORT.md, contract 3 and its ratchet gate).
//!
//! Joel, 2026-12-25: "Are we over serializing again?", then "must not mess up frames and other
//! blocks of memory. Deliver them cleanly to anyone". A frame, a sound or a mind's stored bytes is
//! a block, and whoever needs it reads it where it was written. A PNG, a JPEG or a base64 string
//! made between two parts of one node pays an encode, an allocation and a decode to hand over
//! bytes both sides already held, and drops what the block carried (its planes, its stamp, its
//! lease). Read on 2026-12-25, a camera frame's way to a model was planes, then a PNG, then base64
//! text, then the PNG's bytes again, then a decode inside the engine: each step in a different
//! crate, so no one file looked wrong.
//!
//! The sites, read from tokens (a call broken over two lines is one site; a string, a comment and
//! a `use` are none):
//! - **base64**: one of the crate's engines used (a method called on it, the engine lent to a
//!   call, or its path through `general_purpose` written), under the name the crate gives it,
//!   the prelude's, or the one a `use .. as` gave it or its module here; an engine built by
//!   hand; the crate's old free functions;
//! - **an image codec**: the `image` crate's readers and writers of an encoded image, a format's
//!   encoder or decoder built, and the engine binding's decode of an encoded image (`mtmd`'s
//!   bitmap from a buffer or a file).
//!
//! A helper that wraps one of these is one site, in the helper: the count reaches zero when the
//! encoders are gone, and a helper with no caller left is deleted with them.
//!
//! # Edges
//!
//! Bytes do enter and leave a node in forms another program chose: a credential that travels as
//! text, a script handed to PowerShell, a cloud API's protocol. The file that speaks such a wire
//! is named once in [`EDGES`] with the wire it speaks, and its sites are not counted. A row is a
//! claim a reviewer reads: every site in that file, and in its own tests, is at that wire. A file
//! that also encodes for another part of the node is not an edge until that is gone, and a row
//! whose file encodes nothing any more fails a test here, so the list cannot outlive what it
//! excuses.
//!
//! # How it holds
//!
//! Like every shape: in production and in tests, each total only falling ([`super::hold`]). A
//! file the change touches keeps its sites for now ([`HeldOnly::CrossFile`]): a producer encodes
//! because the request type it must fill carries base64 text (`continuum-engine`'s `ImageInput`),
//! so its fix is in another crate. When that type carries a frame, a touched file ends clean.
//!
//! base64 was counted before by [`crate::boundary_serialization`], as text on one line, and any
//! comment beside the call excused it; it is counted here alone.

use super::{Shape, Site, Unit};
use crate::lexer::tokens::{matching_close, Kind, Token};
use crate::ratchet::{HeldOnly, Touched};

pub struct EncodedInsideTheNode;

const BASE64: &str = "a base64 engine used";
const IMAGE_CODEC: &str = "an image codec entered";

/// The files where bytes enter or leave the node in a form another program chose, each with the
/// wire it speaks. Their sites are not counted.
pub const EDGES: &[(&str, &str)] = &[
    ("core/continuum-core/src/modules/auth.rs", "OAuth: a PKCE verifier, its challenge and the state are base64url text (RFC 7636)"),
    ("core/continuum-kernel/src/routing/grant_issuance.rs", "airc: a signed capability grant travels as text in an envelope header"),
    ("core/continuum-core/src/ipc/command_ingress.rs", "airc: the grant in an envelope header, read once where a command comes in"),
    ("core/continuum-host/src/install/windows.rs", "PowerShell: -EncodedCommand takes a script as UTF-16LE base64"),
    ("core/continuum-core/src/bin/continuum/core_service.rs", "PowerShell: a receipt's bytes are handed to a script as base64 text"),
    ("core/continuum-live/src/live/audio/stt/openai_realtime.rs", "OpenAI's realtime protocol: audio is base64 inside its JSON events"),
    ("core/continuum-workspec/src/proof.rs", "the work spec's proof (CambrianTech/forge-alloy spec/formats.md): an entry's key and signature are base64url text"),
];

/// Whether `repo` is an edge: a file named in [`EDGES`], or that file's own tests moved out beside it
/// (`x/tests.rs`, `x/tests/..`), which speak the same wire.
fn is_edge(repo: &str) -> bool {
    EDGES.iter().any(|(file, _)| {
        let its_tests = |module: &str| repo.strip_prefix(module).is_some_and(|rest| rest == "/tests.rs" || rest.starts_with("/tests/"));
        *file == repo || file.strip_suffix(".rs").is_some_and(its_tests)
    })
}

impl Shape for EncodedInsideTheNode {
    fn name(&self) -> &'static str {
        "encoded_inside_the_node"
    }

    fn advice(&self) -> &'static str {
        "Hand the block over as it is: a frame by its lease (`continuum-frame-block`), bytes as `&[u8]` or \
         `Arc<[u8]>`, a stored blob by its handle. Encode only where bytes leave the node in a form another \
         program chose, in a file named in EDGES with the wire it speaks \
         (core/source-hygiene/src/shapes/encoded_inside_the_node.rs)."
    }

    fn touched(&self) -> Touched {
        Touched::HeldOnly(HeldOnly::CrossFile)
    }

    fn sites(&self, unit: &Unit) -> Vec<Site> {
        if is_edge(&unit.text.repo) {
            return Vec::new();
        }
        encoders(&unit.code)
    }
}

/// Every encoder entered in `code`, whoever's file it is.
fn encoders(code: &[Token]) -> Vec<Site> {
    let renamed = Renamed::of(code);
    let mut out = Vec::new();
    let mut at = 0;
    while at < code.len() {
        if let Some(end) = use_end(code, at) {
            at = end;
            continue;
        }
        if code[at].kind == Kind::Ident {
            if base64_used(code, at, &renamed) {
                out.push(Site { line: code[at].line, what: BASE64 });
            } else if image_codec(code, at) {
                out.push(Site { line: code[at].line, what: IMAGE_CODEC });
            }
        }
        at += 1;
    }
    out
}

/// Where the `use` item whose keyword is at `at` ends (one past its `;`), or `None` when the token
/// opens no item (`use<'a>`, the 2024 capture list, is part of a type).
fn use_end(code: &[Token], at: usize) -> Option<usize> {
    let item = code[at].is_ident("use") && !code.get(at + 1).is_some_and(|t| t.is('<'));
    item.then(|| code[at..].iter().position(|t| t.is(';')).map_or(code.len(), |n| at + n + 1)) // map_or: an item the text ends inside runs to the end
}

/// base64's engines by the names the crate gives them in `engine::general_purpose`.
const ENGINES: &[&str] = &["STANDARD", "STANDARD_NO_PAD", "URL_SAFE", "URL_SAFE_NO_PAD"];

/// The same engines by the names `base64::prelude` gives them: no other crate's.
const PRELUDE_ENGINES: &[&str] = &["BASE64_STANDARD", "BASE64_STANDARD_NO_PAD", "BASE64_URL_SAFE", "BASE64_URL_SAFE_NO_PAD"];

/// The module the engines live in: a short engine name reached through a path is base64's only
/// when this is the path's last module.
const ENGINE_MODULE: &str = "general_purpose";

/// The names this text's `use` items give base64's engines (`STANDARD as B64`) and their module
/// (`general_purpose as gp`).
#[derive(Default)]
struct Renamed<'a> {
    engines: Vec<&'a str>,
    modules: Vec<&'a str>,
}

impl<'a> Renamed<'a> {
    fn of(code: &[Token<'a>]) -> Self {
        let mut out = Self::default();
        let mut at = 0;
        while at < code.len() {
            let Some(end) = use_end(code, at) else {
                at += 1;
                continue;
            };
            for named in at..end {
                let name = code[named].text;
                let given = code.get(named + 1).filter(|t| t.is_ident("as")).and_then(|_| code.get(named + 2)).filter(|t| t.kind == Kind::Ident && t.text != "_");
                match given {
                    Some(alias) if ENGINES.contains(&name) || PRELUDE_ENGINES.contains(&name) => out.engines.push(alias.text),
                    Some(alias) if name == ENGINE_MODULE => out.modules.push(alias.text),
                    _ => {}
                }
            }
            at = end;
        }
        out
    }
}

/// The token after `::` when a path continues past the token at `at`.
fn path_after<'c, 'a>(code: &'c [Token<'a>], at: usize) -> Option<&'c Token<'a>> {
    (code.get(at + 1).is_some_and(|t| t.is(':')) && code.get(at + 2).is_some_and(|t| t.is(':'))).then(|| code.get(at + 3)).flatten()
}

/// The module the token at `at` is reached through (`module::token`), when it is reached through one.
fn path_before<'c, 'a>(code: &'c [Token<'a>], at: usize) -> Option<&'c Token<'a>> {
    (at >= 3 && code[at - 1].is(':') && code[at - 2].is(':')).then(|| &code[at - 3])
}

/// Whether the identifier at `at` is base64 at work. A short engine name is also what another
/// crate could call a constant of its own (`Quality::STANDARD.bits()`, review 2efd7dd4). So one
/// reached through a path counts only when that path's last module is base64's, and a bare one
/// counts where it is used as an engine: a method called on it, or the engine lent to a call.
fn base64_used(code: &[Token], at: usize, renamed: &Renamed) -> bool {
    let name = code[at].text;
    if PRELUDE_ENGINES.contains(&name) {
        return true;
    }
    if ENGINES.contains(&name) || renamed.engines.contains(&name) {
        return match path_before(code, at) {
            Some(module) => module.is_ident(ENGINE_MODULE) || renamed.modules.contains(&module.text),
            None => code.get(at + 1).is_some_and(|t| t.is('.')) || (at >= 1 && code[at - 1].is('&')),
        };
    }
    let then = path_after(code, at);
    let old_free_function = name == "base64"
        && then.is_some_and(|t| t.text.starts_with("encode") || t.text.starts_with("decode"))
        && code.get(at + 4).is_some_and(|t| t.is('('));
    (name == "GeneralPurpose" && then.is_some_and(|t| t.is_ident("new"))) || old_free_function
}

/// Entries into a codec that no other crate would name so: counted wherever they are called.
const CODEC_CALLS: &[&str] = &[
    "load_from_memory",
    "load_from_memory_with_format",
    "save_with_format",
    "save_buffer_with_format",
    "write_buffer_with_format",
    "mtmd_helper_bitmap_init_from_buf",
    "mtmd_helper_bitmap_init_from_file",
];

/// The `image` crate's entries with everyday names: counted only as `image::name(`.
const IMAGE_FUNCTIONS: &[&str] = &["open", "load", "guess_format", "image_dimensions", "save_buffer"];

/// The formats the `image` crate has a codec for: `JpegEncoder`, `PngDecoder`.
const FORMATS: &[&str] = &["Avif", "Bmp", "Dds", "Farbfeld", "Gif", "Hdr", "Ico", "Jpeg", "OpenExr", "Png", "Pnm", "Qoi", "Tga", "Tiff", "WebP"];

/// Whether the identifier at `at` enters an image codec.
fn image_codec(code: &[Token], at: usize) -> bool {
    let name = code[at].text;
    let called = code.get(at + 1).is_some_and(|t| t.is('('));
    let defined = at >= 1 && code[at - 1].is_ident("fn");
    let then = path_after(code, at);
    let codec = name.strip_suffix("Encoder").or_else(|| name.strip_suffix("Decoder")).is_some_and(|format| FORMATS.contains(&format));
    (CODEC_CALLS.contains(&name) && called && !defined)
        || ((name == "ImageReader" || codec) && then.is_some())
        || (name == "image" && then.is_some_and(|t| IMAGE_FUNCTIONS.contains(&t.text)) && code.get(at + 4).is_some_and(|t| t.is('(')))
        || (name == "write_to" && called && code[at + 1..matching_close(code, at + 1)].iter().any(|t| t.is_ident("ImageFormat")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer::tokens::tokenize;
    use crate::shapes::{CrateDir, Half, Target, Text};

    fn found(src: &str) -> Vec<&'static str> {
        encoders(&tokenize(src).code).into_iter().map(|s| s.what).collect()
    }

    fn counted_at(repo: &str, src: &str) -> usize {
        let text = Text { repo: repo.into(), krate: CrateDir("x".into()), half: Half::Production, target: Target::Library, text: src.into() };
        let unit = Unit { text: &text, code: tokenize(&text.text).code, lines: text.text.lines().collect() };
        EncodedInsideTheNode.sites(&unit).len()
    }

    // what this catches: a new encode between two parts of the node, in any core crate.
    #[test]
    fn encoded_inside_the_node_only_falls() {
        crate::shapes::hold(EncodedInsideTheNode);
    }

    // what this catches: a spelling of base64 the count does not see. The old rule read one line of
    // text, so the wrapped call and the trait-path call below were invisible to it.
    #[test]
    fn a_base64_engine_used_is_a_site_however_it_is_spelled() {
        assert_eq!(found("fn f(b: &[u8]) -> String { STANDARD.encode(b) }"), [BASE64]);
        assert_eq!(found("fn f(t: &str) {\n    let bytes = base64::engine::general_purpose::STANDARD\n        .decode(t);\n}"), [BASE64]);
        assert_eq!(found("fn f(b: &[u8]) -> String { base64::Engine::encode(&base64::engine::general_purpose::STANDARD, b) }"), [BASE64]);
        assert_eq!(found("fn f(b: &[u8]) -> String { Engine::encode(&URL_SAFE_NO_PAD, b) }"), [BASE64]);
        assert_eq!(found("use base64::prelude::*;\nfn f(b: &[u8]) -> String { BASE64_STANDARD.encode(b) }"), [BASE64]);
        assert_eq!(found("use base64::{engine::general_purpose::STANDARD as B64, Engine as _};\nfn f(b: &[u8]) -> String { B64.encode(b) }"), [BASE64]);
        assert_eq!(found("use base64::engine::general_purpose as gp;\nfn f(b: &[u8]) -> String { gp::STANDARD.encode(b) }"), [BASE64]);
        assert_eq!(found("fn f(b: &[u8]) -> String { base64::encode(b) }"), [BASE64]);
        assert_eq!(found("const MINE: GeneralPurpose = GeneralPurpose::new(&alphabet::STANDARD, PAD);"), [BASE64]);
    }

    // what this catches: an image compressed or decompressed by a route the count does not see.
    #[test]
    fn an_image_codec_entered_is_a_site() {
        assert_eq!(found("fn f(b: &[u8]) { let img = image::load_from_memory(b); }"), [IMAGE_CODEC]);
        assert_eq!(found("fn f(img: &RgbImage, out: &mut Cursor<Vec<u8>>) {\n    img\n        .write_to(out, image::ImageFormat::Png);\n}"), [IMAGE_CODEC]);
        assert_eq!(found("fn f(b: &[u8]) { let r = image::ImageReader::new(Cursor::new(b)).with_guessed_format(); }"), [IMAGE_CODEC]);
        assert_eq!(found("fn f(b: &[u8]) { let format = image::guess_format(b); }"), [IMAGE_CODEC]);
        assert_eq!(found("fn f(w: &mut Vec<u8>) { let e = image::codecs::jpeg::JpegEncoder::new_with_quality(w, 80); }"), [IMAGE_CODEC]);
        assert_eq!(found("fn f(ctx: Ctx, b: &[u8]) { unsafe { sys::mtmd_helper_bitmap_init_from_buf(ctx, b.as_ptr(), b.len()) }; }"), [IMAGE_CODEC]);
    }

    // what this catches: the count charging code that encodes nothing, which would fail a change
    // for a name it only imports, defines for itself or shares with base64.
    #[test]
    fn an_import_a_name_of_ones_own_and_a_plain_write_are_not_sites() {
        assert!(found("use base64::engine::general_purpose::STANDARD;\nuse base64::Engine;").is_empty(), "an import encodes nothing");
        assert!(found("use image::{codecs::png::PngEncoder, ImageFormat, ImageReader};").is_empty(), "an import decodes nothing");
        assert!(found("const STANDARD: Tier = Tier::Middle;\nfn f(t: Tier) -> bool { t == STANDARD }").is_empty(), "another crate's constant");
        assert!(found("fn f() -> u8 { Quality::STANDARD.bits() }\nfn g() -> &'static Tier { &Tier::STANDARD }").is_empty(), "another type's constant, by its path");
        assert!(found("fn guess_format(name: &str) -> Format { Format::of(name) }\nfn g() { guess_format(\"a\"); }").is_empty(), "a function of one's own");
        assert!(found("fn f(w: &mut W, block: &Block) { block.write_to(w); }").is_empty(), "a write that names no image format");
        assert!(found("fn mime(f: ImageFormat) -> &'static str { match f { ImageFormat::Png => \"image/png\", _ => \"\" } }").is_empty(), "a format named, nothing coded");
        assert!(found("fn f() -> impl Sized + use<> { 0 }").is_empty(), "a capture list is no import");
    }

    // what this catches: an edge counted (a new credential or script would then fail a change), a
    // file that is not an edge excused, and a row left behind after its file stopped encoding,
    // which would excuse whatever is written at that path next.
    #[test]
    fn an_edge_is_not_counted_and_every_edge_still_encodes() {
        let encode = "fn f(b: &[u8]) -> String { STANDARD.encode(b) }";
        assert_eq!(counted_at("core/continuum-core/src/modules/auth.rs", encode), 0);
        assert_eq!(counted_at("core/continuum-core/src/ipc/command_ingress/tests/required_metadata.rs", encode), 0, "an edge's own tests");
        assert_eq!(counted_at("core/continuum-core/src/modules/authority.rs", encode), 1);
        assert_eq!(counted_at("core/continuum-core/src/modules/auth/session.rs", encode), 1, "a file under an edge is not the edge");
        let checkout = crate::scanned_checkout();
        for (file, wire) in EDGES {
            let text = std::fs::read_to_string(checkout.join(file)).unwrap_or_default(); // unwrap_or_default: a file that is gone encodes nothing, the failure below
            assert!(!encoders(&tokenize(&text).code).is_empty(), "{file} is named an edge ({wire}) and encodes nothing: take its row out of EDGES");
        }
    }
}
