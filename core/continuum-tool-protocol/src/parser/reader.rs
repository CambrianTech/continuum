//! The one reader of a call written in her text, the parent every format leaf answers to.
//!
//! A leaf ([`ToolCallFormat`]) knows only its grammar: where a call starts and ends, which span is
//! the tool's name and which are its arguments. It reports what it found as [`Spelled`]: the name as
//! she wrote it, and her arguments either as JSON she wrote (already typed) or as text values she
//! wrote one per name (`<parameter=k>v</parameter>`, `--k v`, `k="v"`). The reader does the rest
//! once, for every leaf: it types each text value by the property the offered tool declares, mints
//! the call's id, and settles a call written without arguments to an empty object.
//!
//! This is upstream's shape (`common_chat_peg_builder`, whose model leaves tag only a tool's name,
//! argument names and values, and whose base types each value by the declared schema: a
//! string-declared value is kept as text, anything else is read as JSON). A value that does not
//! read as what its property declares stays the text she wrote, and the command's argument decoder
//! (`continuum-kernel` `arguments`, the one owner of argument refusals) refuses it naming the
//! property; a tool nobody offered keeps its text values and meets the executor's unknown-command
//! teacher. The reader never guesses a type from how a value looks.

use std::collections::BTreeMap;

use serde_json::Value;
use uuid::Uuid;

use super::{tool_call_formats, ResolveName};
use crate::{NativeToolSpec, ToolCall};

/// Her text values by argument name, as a text-spelled format wrote them (a repeated name keeps its
/// last value, as a JSON object would).
pub(super) type TextArguments = BTreeMap<String, String>;

/// How her arguments were written.
#[derive(Debug, Clone, PartialEq)]
pub enum Spelling {
    /// JSON she wrote: its values carry their own types. `null` is a call written without arguments.
    Json(Value),
    /// One text value per name: each is typed by the property the offered tool declares.
    Text(BTreeMap<String, String>),
}

impl Spelling {
    /// A call written with no arguments at all.
    pub(super) fn none() -> Self {
        Self::Text(TextArguments::new())
    }
}

/// A call a format leaf found in her text, before it is read against the offered tools.
#[derive(Debug, Clone, PartialEq)]
pub struct Spelled {
    pub name: String,
    pub arguments: Spelling,
}

impl Spelled {
    pub(super) fn new(name: impl Into<String>, arguments: Spelling) -> Self {
        Self { name: name.into(), arguments }
    }
}

/// Every call her text spells, by the first format (most specific first) that finds any: a model
/// writes one format per turn, so one format's reading never double-counts another's.
pub(super) fn spelled(text: &str, resolve_name: ResolveName) -> Vec<Spelled> {
    for format in tool_call_formats() {
        let found = format.parse(text, resolve_name);
        if !found.is_empty() {
            return found;
        }
    }
    Vec::new()
}

/// Whether her text spells any call: for the paths that keep a call's text out of what others read,
/// never to run it (running reads through a [`CallReader`]).
pub fn spells_a_call(text: &str, resolve_name: ResolveName) -> bool {
    !spelled(text, resolve_name).is_empty()
}

/// The names of the calls her text spells, as she wrote them.
pub fn spelled_names(text: &str, resolve_name: ResolveName) -> Vec<String> {
    spelled(text, resolve_name).into_iter().map(|call| call.name.trim().to_owned()).collect()
}

/// Reads the calls in her text against the tools she was offered.
pub struct CallReader<'a> {
    tools: Vec<&'a NativeToolSpec>,
    resolve_name: ResolveName,
}

impl<'a> CallReader<'a> {
    /// A reader of calls against `offered`, every tool she was offered (none: nothing is typed, and
    /// any call she writes meets the executor's unknown-command teacher).
    pub fn new(offered: impl IntoIterator<Item = &'a NativeToolSpec>, resolve_name: ResolveName) -> Self {
        Self { tools: offered.into_iter().collect(), resolve_name }
    }

    /// Every call her text spells, typed by the tools she was offered.
    pub fn calls(&self, text: &str) -> Vec<ToolCall> {
        spelled(text, self.resolve_name).into_iter().map(|call| self.call(call)).collect()
    }

    /// One spelled call as the tool receives it.
    pub fn call(&self, spelled: Spelled) -> ToolCall {
        let name = spelled.name.trim().to_owned();
        let input = match spelled.arguments {
            Spelling::Json(Value::Null) => Value::Object(serde_json::Map::new()),
            Spelling::Json(written) => written,
            Spelling::Text(values) => {
                let declared = self.declared(&name);
                Value::Object(values.into_iter().map(|(key, text)| {
                    let typed = match declared.and_then(|tool| Property::of(tool, &key)) {
                        Some(property) => property.typed(text),
                        None => Value::String(text),
                    };
                    (key, typed)
                }).collect())
            }
        };
        ToolCall { id: format!("jip-{}", Uuid::new_v4()), name, input }
    }

    /// The offered tool her written name means: its own name, or the same command under another
    /// spelling (`code_edit` and `code/edit` are one tool).
    fn declared(&self, name: &str) -> Option<&'a NativeToolSpec> {
        let wanted = (self.resolve_name)(name);
        self.tools.iter().copied().find(|tool| tool.name == name || (self.resolve_name)(&tool.name) == wanted)
    }
}

/// The JSON kinds a property's schema admits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Kinds(u8);

impl Kinds {
    const NONE: Self = Self(0);
    const STRING: Self = Self(1);
    const NUMBER: Self = Self(2);
    const BOOLEAN: Self = Self(4);
    const NULL: Self = Self(8);
    const OBJECT: Self = Self(16);
    const ARRAY: Self = Self(32);
    /// A schema that states no kind admits every kind.
    const ANY: Self = Self(63);

    fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    fn named(kind: &str) -> Self {
        match kind {
            "string" => Self::STRING,
            "number" | "integer" => Self::NUMBER,
            "boolean" => Self::BOOLEAN,
            "null" => Self::NULL,
            "object" => Self::OBJECT,
            "array" => Self::ARRAY,
            _ => Self::ANY,
        }
    }

    fn of_value(value: &Value) -> Self {
        match value {
            Value::String(_) => Self::STRING,
            Value::Number(_) => Self::NUMBER,
            Value::Bool(_) => Self::BOOLEAN,
            Value::Null => Self::NULL,
            Value::Object(_) => Self::OBJECT,
            Value::Array(_) => Self::ARRAY,
        }
    }

    fn admits(self, value: &Value) -> bool {
        self.0 & Self::of_value(value).0 != 0
    }
}

/// One declared property: its schema, with the tool's definitions its `$ref`s name.
struct Property<'a> {
    schema: &'a Value,
    definitions: Option<&'a Value>,
}

impl<'a> Property<'a> {
    /// A `$ref` chain longer than this is a recursive definition: it states no further kind.
    const REF_DEPTH: u8 = 8;

    fn of(tool: &'a NativeToolSpec, key: &str) -> Option<Self> {
        let schema = tool.input_schema.properties.get(key)?;
        Some(Self { schema, definitions: tool.input_schema.definitions.as_ref() })
    }

    /// Her text as the value this property declares: kept as text when only a string is declared,
    /// else read as JSON when it reads as a kind the property admits, else the text she wrote.
    fn typed(&self, text: String) -> Value {
        let kinds = self.kinds(self.schema, Self::REF_DEPTH);
        if kinds == Kinds::STRING {
            return Value::String(text);
        }
        match serde_json::from_str::<Value>(text.trim()) {
            Ok(value) if kinds.admits(&value) => value,
            _ => Value::String(text),
        }
    }

    fn kinds(&self, schema: &Value, depth: u8) -> Kinds {
        let Some(schema) = schema.as_object() else { return Kinds::ANY };
        if let Some(reference) = schema.get("$ref").and_then(Value::as_str) {
            let name = reference.rsplit('/').next();
            let target = name.and_then(|name| self.definitions.and_then(|definitions| definitions.get(name)));
            return match (target, depth) {
                (Some(target), 1..) => self.kinds(target, depth - 1),
                _ => Kinds::ANY,
            };
        }
        if let Some(kind) = schema.get("type") {
            return match kind {
                Value::String(kind) => Kinds::named(kind),
                Value::Array(kinds) => kinds.iter().filter_map(Value::as_str).map(Kinds::named).fold(Kinds::NONE, Kinds::union),
                _ => Kinds::ANY,
            };
        }
        if let Some(values) = schema.get("enum").and_then(Value::as_array) {
            return values.iter().map(Kinds::of_value).fold(Kinds::NONE, Kinds::union);
        }
        if let Some(value) = schema.get("const") {
            return Kinds::of_value(value);
        }
        let members = ["anyOf", "oneOf", "allOf"].iter().filter_map(|key| schema.get(*key).and_then(Value::as_array)).flatten();
        let union = members.map(|member| self.kinds(member, depth)).fold(Kinds::NONE, Kinds::union);
        if union == Kinds::NONE { Kinds::ANY } else { union }
    }
}
