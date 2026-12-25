//! One size limit for everything an agent reads. Plan 411 measured what
//! OpenCode, Vibe, Antigravity CLI and Claude Code pass to the model uncut.
//! Longer results are returned in parts that keep the shape of the data.
use std::hash::{DefaultHasher, Hash, Hasher};

use rmcp::{
    ErrorData,
    model::{CallToolResult, ContentBlock, JsonObject, Tool},
};
use serde_json::{Map, Value, json};

/// Compact JSON bytes of a result.
pub(crate) const MAX_BYTES: usize = 8 * 1024;
/// Characters of the same result formatted with two-space indentation (Vibe).
pub(crate) const MAX_CHARS: usize = 14_000;
/// Room for `complete`, `next_step`, `next_cursor` and `continues_at`.
const ENVELOPE: usize = 1024;
/// A shorter piece of text is not worth a separate chunk.
const MIN_CHUNK: usize = 512;
/// Indentation alone would fill a part with deeper data, so large values at
/// this level are returned as JSON text.
const MAX_DEPTH: usize = 24;
const PREFIX: &str = "part.";
/// Tools without a read-only annotation that only read, so a later part can
/// be produced by running them again.
const REPEATABLE: &[&str] = &[
    "browse_github_plugins",
    "discover_mcp_tools",
    "get_github_plugin_listing",
    "get_graphql_schema",
    "get_marketplace_plugin_listing",
    "get_workflow_endpoint",
    "get_workflow_variable",
    "list_environment_variables",
    "list_environments",
    "list_plugin_credentials",
    "list_workflow_endpoints",
    "list_workflow_variables",
];

#[derive(Clone, Copy, Default, Debug)]
struct Size {
    bytes: usize,
    chars: usize,
}

impl Size {
    fn within(self, room: Size) -> bool {
        self.bytes <= room.bytes && self.chars <= room.chars
    }

    fn add(&mut self, other: Size) {
        self.bytes += other.bytes;
        self.chars += other.chars;
    }

    fn take(&mut self, other: Size) {
        self.bytes = self.bytes.saturating_sub(other.bytes);
        self.chars = self.chars.saturating_sub(other.chars);
    }
}

fn text_size(text: &str) -> Size {
    // Escaping only adds ASCII, so the added bytes are also added characters.
    let bytes = json!(text).to_string().len();
    Size {
        bytes,
        chars: bytes - text.len() + text.chars().count(),
    }
}

/// Separator, indentation and optional key in front of a child.
fn child_size(key: Option<&str>, depth: usize) -> Size {
    let mut size = Size {
        bytes: 1,
        chars: 2 * (depth + 1) + 2,
    };
    if let Some(key) = key {
        size.add(text_size(key));
        size.bytes += 1;
        size.chars += 2;
    }
    size
}

fn container_size(depth: usize) -> Size {
    Size {
        bytes: 2,
        chars: 2 * depth + 3,
    }
}

/// Upper bound for both formats of a value nested `depth` levels deep.
fn measure(value: &Value, depth: usize) -> Size {
    match value {
        Value::String(text) => text_size(text),
        Value::Array(items) => {
            let mut size = container_size(depth);
            for item in items {
                size.add(child_size(None, depth));
                size.add(measure(item, depth + 1));
            }
            size
        }
        Value::Object(fields) => {
            let mut size = container_size(depth);
            for (key, item) in fields {
                size.add(child_size(Some(key), depth));
                size.add(measure(item, depth + 1));
            }
            size
        }
        other => {
            let length = other.to_string().len();
            Size {
                bytes: length,
                chars: length,
            }
        }
    }
}

const LIMIT: Size = Size {
    bytes: MAX_BYTES,
    chars: MAX_CHARS,
};

pub(crate) fn fits(value: &Value) -> bool {
    measure(value, 0).within(LIMIT)
}

/// Bytes that leave room for the fields around a page of entries.
pub(crate) const PAGE_BYTES: usize = MAX_BYTES - ENVELOPE;

/// As many entries as fit in one result, at least one.
pub(crate) fn page(entries: impl Iterator<Item = Value>) -> Vec<Value> {
    let mut room = page_room();
    let mut page = Vec::new();
    for entry in entries {
        let mut size = child_size(None, 1);
        size.add(measure(&entry, 2));
        if !page.is_empty() && !size.within(room) {
            break;
        }
        room.take(size);
        page.push(entry);
    }
    page
}

/// End of the longest text piece from `offset` that leaves room for a small
/// envelope, however much the text grows when escaped as JSON.
pub(crate) fn chunk_end(text: &str, offset: usize) -> usize {
    text_end(
        text,
        offset,
        Size {
            bytes: MAX_BYTES - 2 * ENVELOPE,
            chars: MAX_CHARS - 2 * ENVELOPE,
        },
    )
}

fn text_end(text: &str, offset: usize, room: Size) -> usize {
    let mut used = Size { bytes: 2, chars: 2 };
    let mut buffer = [0; 4];
    for (index, character) in text[offset..].char_indices() {
        let mut size = text_size(character.encode_utf8(&mut buffer));
        size.take(Size { bytes: 2, chars: 2 });
        used.add(size);
        if !used.within(room) {
            return offset + index;
        }
    }
    text.len()
}

/// Native continuation fields come last, so only the final part names them.
fn ordered(fields: &Map<String, Value>, top: bool) -> Vec<(&String, &Value)> {
    let mut entries: Vec<_> = fields.iter().collect();
    if top {
        entries.sort_by_key(|(key, _)| key.as_str() == "next" || key.starts_with("next_"));
    }
    entries
}

fn as_text(value: &Value, depth: usize) -> Option<Value> {
    let room = Size {
        bytes: PAGE_BYTES - 2048,
        chars: MAX_CHARS - ENVELOPE - 4096,
    };
    (depth == MAX_DEPTH
        && (value.is_array() || value.is_object())
        && !measure(value, depth).within(room))
    .then(|| json!(value.to_string()))
}

struct Taken {
    value: Option<Value>,
    /// Child positions of the first content that is not included.
    rest: Option<Vec<usize>>,
}

/// Take as much as fits, starting at `from`. `force` guarantees progress on an
/// otherwise empty part.
fn take(value: &Value, from: &[usize], depth: usize, room: &mut Size, force: bool) -> Taken {
    if from.is_empty() {
        let size = measure(value, depth);
        if size.within(*room) {
            room.take(size);
            return Taken {
                value: Some(value.clone()),
                rest: None,
            };
        }
    }
    if let Some(text) = as_text(value, depth) {
        return take(&text, from, depth, room, force);
    }
    let nothing = |from: &[usize]| Taken {
        value: None,
        rest: Some(from.to_vec()),
    };
    if let Value::String(text) = value {
        let offset = text.floor_char_boundary(from.first().copied().unwrap_or(0));
        if !force
            && (room.bytes.min(room.chars) < MIN_CHUNK || measure(value, depth).within(page_room()))
        {
            return nothing(from);
        }
        let mut end = text_end(text, offset, *room);
        if end == offset && offset < text.len() {
            if !force {
                return nothing(from);
            }
            end = text.ceil_char_boundary(offset + 1);
        }
        let piece = &text[offset..end];
        room.take(text_size(piece));
        return Taken {
            value: Some(json!(piece)),
            rest: (end < text.len()).then(|| vec![end]),
        };
    }
    let children: Vec<(Option<&String>, &Value)> = match value {
        Value::Object(fields) => ordered(fields, depth == 0)
            .into_iter()
            .map(|(key, item)| (Some(key), item))
            .collect(),
        Value::Array(items) => items.iter().map(|item| (None, item)).collect(),
        scalar => {
            // Scalars are short; only an exhausted part cannot hold one.
            return if force {
                Taken {
                    value: Some(scalar.clone()),
                    rest: None,
                }
            } else {
                nothing(from)
            };
        }
    };
    let start = from.first().copied().unwrap_or(0);
    let in_array = matches!(value, Value::Array(_));
    room.take(container_size(depth));
    let mut kept: Vec<(Option<&String>, Value)> = Vec::new();
    let mut rest = None;
    for (index, (key, item)) in children.iter().enumerate().skip(start) {
        let inner: &[usize] = if index == start {
            from.get(1..).unwrap_or(&[])
        } else {
            &[]
        };
        let first = force && kept.is_empty();
        let mut left = *room;
        left.take(child_size(key.map(String::as_str), depth));
        // Keep a list entry in one piece when a part of its own can hold it.
        let whole = in_array && inner.is_empty() && measure(item, depth + 1).within(page_room());
        if whole && !first && !measure(item, depth + 1).within(left) {
            rest = Some(vec![index]);
            break;
        }
        let taken = take(item, inner, depth + 1, &mut left, first);
        let Some(part) = taken.value else {
            rest = Some([&[index], inner].concat());
            break;
        };
        *room = left;
        kept.push((*key, part));
        if let Some(path) = taken.rest {
            rest = Some([&[index], path.as_slice()].concat());
            break;
        }
    }
    if kept.is_empty() && rest.is_some() {
        return nothing(from);
    }
    let value = if in_array {
        Value::Array(kept.into_iter().map(|(_, item)| item).collect())
    } else {
        Value::Object(
            kept.into_iter()
                .filter_map(|(key, item)| Some((key?.clone(), item)))
                .collect(),
        )
    };
    Taken {
        value: Some(value),
        rest,
    }
}

fn page_room() -> Size {
    Size {
        bytes: MAX_BYTES - ENVELOPE,
        chars: MAX_CHARS - ENVELOPE,
    }
}

/// Readable form of a position, for example `nodes[3].config.text`.
fn location(value: &Value, path: &[usize], depth: usize) -> Option<(String, bool)> {
    let Some((&index, inner)) = path.split_first() else {
        return Some((String::new(), false));
    };
    if as_text(value, depth).is_some() {
        return Some((String::new(), index > 0));
    }
    let (step, child) = match value {
        Value::Object(fields) => {
            let (key, child) = *ordered(fields, depth == 0).get(index)?;
            (format!(".{key}"), child)
        }
        Value::Array(items) => (format!("[{index}]"), items.get(index)?),
        Value::String(_) => return Some((String::new(), index > 0)),
        _ => return None,
    };
    let (tail, text) = location(child, inner, depth + 1)?;
    Some((format!("{step}{tail}"), text))
}

/// Hash of everything returned before `path`, to notice changed data.
fn hash_before(value: &Value, path: &[usize], depth: usize, hasher: &mut DefaultHasher) {
    let Some((&index, inner)) = path.split_first() else {
        return;
    };
    if let Some(text) = as_text(value, depth) {
        return hash_before(&text, path, depth, hasher);
    }
    let mut children = |items: Vec<&Value>| {
        for item in items.iter().take(index) {
            item.to_string().hash(hasher);
        }
        if let Some(item) = items.get(index) {
            hash_before(item, inner, depth + 1, hasher);
        }
    };
    match value {
        Value::Object(fields) => children(
            ordered(fields, depth == 0)
                .into_iter()
                .map(|(_, item)| item)
                .collect(),
        ),
        Value::Array(items) => children(items.iter().collect()),
        Value::String(text) => text[..text.floor_char_boundary(index)].hash(hasher),
        _ => {}
    }
}

fn prefix_hash(value: &Value, path: &[usize]) -> u32 {
    let mut hasher = DefaultHasher::new();
    hash_before(value, path, 0, &mut hasher);
    hasher.finish() as u32
}

fn request_hash(name: &str, arguments: &JsonObject) -> u32 {
    let mut hasher = DefaultHasher::new();
    name.hash(&mut hasher);
    for (key, value) in arguments.iter().filter(|(_, value)| !value.is_null()) {
        key.hash(&mut hasher);
        value.to_string().hash(&mut hasher);
    }
    hasher.finish() as u32
}

/// Position in a result that an earlier call returned incompletely.
#[derive(Default)]
struct Start {
    path: Vec<usize>,
    seen: Option<u32>,
}

/// One request whose result may need several parts.
pub(crate) struct Request {
    name: String,
    /// The same request can be run again to produce the next part.
    repeatable: bool,
    arguments: JsonObject,
    /// Names of the tool's own arguments.
    parameters: Vec<String>,
    start: Start,
}

pub(crate) fn repeatable(tool: &Tool) -> bool {
    tool.annotations
        .as_ref()
        .is_some_and(|hints| hints.read_only_hint == Some(true))
        || REPEATABLE.contains(&tool.name.as_ref())
}

/// These combine reading and writing in one tool.
fn repeatable_call(tool: &Tool, arguments: &JsonObject) -> bool {
    let action = |value: &Value, reads: &[&str]| value.as_str().is_some_and(|a| reads.contains(&a));
    match tool.name.as_ref() {
        "manage_package_draft" => arguments
            .get("operation")
            .is_some_and(|operation| action(&operation["action"], &["list", "read"])),
        "agent_library" => serde_json::from_value::<wormation_app::agent_library::Request>(
            Value::Object(arguments.clone()),
        )
        .is_ok_and(|request| !request.writes()),
        "import_package" => arguments.get("bindings").is_none_or(Value::is_null),
        "review_plugin_replacement" => arguments.get("review").is_none_or(Value::is_null),
        _ => repeatable(tool),
    }
}

const PARTIAL_READERS: &[&str] = &[
    "manage_package_draft",
    "agent_library",
    "import_package",
    "review_plugin_replacement",
];

/// Offer the cursor on every tool that can continue an incomplete result.
pub(crate) fn advertise(tool: &mut Tool) {
    if !repeatable(tool) && !PARTIAL_READERS.contains(&tool.name.as_ref()) {
        return;
    }
    let schema = std::sync::Arc::make_mut(&mut tool.input_schema);
    let Some(properties) = schema
        .entry("properties")
        .or_insert_with(|| json!({}))
        .as_object_mut()
    else {
        return;
    };
    properties.entry("cursor").or_insert_with(|| {
        json!({"type":["string","null"],
            "description":"Continue an incomplete result: copy next_cursor and repeat the other arguments."})
    });
}

fn decode(cursor: &str) -> Option<(u32, u32, Vec<usize>, Option<String>)> {
    let mut parts = cursor.strip_prefix(PREFIX)?.split('.');
    let request = u32::from_str_radix(parts.next()?, 16).ok()?;
    let seen = u32::from_str_radix(parts.next()?, 16).ok()?;
    let path = parts
        .next()?
        .split('-')
        .map(|index| index.parse().ok())
        .collect::<Option<Vec<usize>>>()?;
    let native = match parts.next() {
        Some(text) => Some(String::from_utf8(hex::decode(text).ok()?).ok()?),
        None => None,
    };
    (parts.next().is_none() && path.len() <= 128).then_some((request, seen, path, native))
}

impl Request {
    /// Remove a continuation cursor from the arguments before the tool runs.
    pub(crate) fn begin(tool: &Tool, arguments: &mut Option<JsonObject>) -> Result<Self, String> {
        let parameters: Vec<String> = tool
            .input_schema
            .get("properties")
            .and_then(Value::as_object)
            .map(|fields| fields.keys().cloned().collect())
            .unwrap_or_default();
        let native = parameters.iter().any(|name| name == "cursor");
        let mut start = Start::default();
        let mut expected = None;
        if let Some(values) = arguments {
            let cursor = values.get("cursor").and_then(Value::as_str);
            if let Some(encoded) = cursor.filter(|text| text.starts_with(PREFIX)) {
                let (request, seen, path, own) = decode(encoded).ok_or(
                    "Invalid cursor. Copy next_cursor from the previous result unchanged, or omit cursor to start again.",
                )?;
                expected = Some(request);
                start = Start {
                    path,
                    seen: Some(seen),
                };
                match own {
                    Some(own) => values.insert("cursor".into(), own.into()),
                    None => values.remove("cursor"),
                };
            } else if !native {
                if cursor.is_some_and(|text| !text.is_empty()) {
                    return Err("Invalid cursor. Copy next_cursor from the previous result unchanged, or omit cursor to start again.".into());
                }
                values.remove("cursor");
            }
        }
        let arguments = arguments.clone().unwrap_or_default();
        if expected.is_some_and(|hash| hash != request_hash(&tool.name, &arguments)) {
            return Err(format!(
                "This cursor belongs to a call of `{}` with other arguments. Repeat the original arguments with it, or omit cursor to start again.",
                tool.name
            ));
        }
        Ok(Self {
            name: tool.name.to_string(),
            repeatable: repeatable_call(tool, &arguments),
            arguments,
            parameters,
            start,
        })
    }

    pub(crate) fn finish(self, result: CallToolResult) -> CallToolResult {
        if result.is_error == Some(true) {
            let text = result
                .content
                .iter()
                .filter_map(|block| block.as_text().map(|text| text.text.as_str()))
                .collect::<Vec<_>>()
                .join("\n");
            return failure(&text);
        }
        let Some(value) = result.structured_content else {
            return result;
        };
        let value = match value {
            Value::Object(_) => value,
            other => json!({"result": other}),
        };
        if self.start.path.is_empty() && fits(&value) {
            return self.whole(value);
        }
        if !self.repeatable {
            return self.shortened(&value);
        }
        self.part(&value)
    }

    /// Point out the tool's own paging in the same way as a split result.
    fn whole(&self, value: Value) -> CallToolResult {
        let steps: Vec<_> = value
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(_, next)| !next.is_null() && *next != "")
            .filter_map(|(key, next)| {
                let argument = match key.as_str() {
                    "next" => "after",
                    key => key.strip_prefix("next_")?,
                };
                (next.is_string() || next.is_number())
                    .then_some(())
                    .filter(|()| self.parameters.iter().any(|name| name == argument))
                    .map(|()| format!("{argument} from {key}"))
            })
            .collect();
        if steps.is_empty() || value.get("complete").is_some() {
            return complete(value);
        }
        let mut marked = value.clone();
        marked["complete"] = json!(false);
        marked["next_step"] = json!(format!(
            "More entries exist. Call {} again with the same arguments and {}.",
            self.name,
            steps.join(" or ")
        ));
        // The note must never be the reason for another part.
        complete(if fits(&marked) { marked } else { value })
    }

    fn part(&self, value: &Value) -> CallToolResult {
        let own = self.arguments.get("cursor").and_then(Value::as_str);
        let mut room = page_room();
        let extra = own.map_or(0, |text| 2 * text.len());
        room.take(Size {
            bytes: extra,
            chars: extra,
        });
        let path = &self.start.path;
        let position = location(value, path, 0);
        if !path.is_empty() && position.is_none() {
            return failure(&format!(
                "The data changed and this part no longer exists. Call {} again without cursor.",
                self.name
            ));
        }
        let changed = self
            .start
            .seen
            .is_some_and(|seen| seen != prefix_hash(value, path));
        let taken = take(value, path, 0, &mut room, true);
        let mut part = taken.value.unwrap_or_else(|| json!({}));
        if !path.is_empty()
            && let Some((place, text)) = position
        {
            let place = place.trim_start_matches('.');
            let place = &place[..place.floor_char_boundary(200)];
            part["continues_at"] = json!(if text {
                format!("{place} (append this text to the previous part)")
            } else {
                place.to_owned()
            });
        }
        let last = taken.rest.is_none();
        let mut step = String::new();
        if changed {
            part["changed"] = json!(true);
            step.push_str(
                "The data changed since the previous part. For a consistent result start again without cursor. ",
            );
        }
        if let Some(rest) = taken.rest {
            let mut cursor = format!(
                "{PREFIX}{:x}.{:x}.{}",
                request_hash(&self.name, &self.arguments),
                prefix_hash(value, &rest),
                rest.iter()
                    .map(usize::to_string)
                    .collect::<Vec<_>>()
                    .join("-")
            );
            if let Some(own) = own {
                cursor = format!("{cursor}.{}", hex::encode(own));
            }
            part["complete"] = json!(false);
            part["next_cursor"] = json!(cursor);
            step.push_str(&format!(
                "This is one part of the result. Call {} again with the same arguments and cursor set to next_cursor, until next_cursor is absent.",
                self.name
            ));
        }
        if !step.is_empty() {
            part["next_step"] = json!(step);
        }
        if last && !changed {
            return self.whole(part);
        }
        complete(part)
    }

    /// The call cannot run twice, so name the way to read the rest.
    fn shortened(&self, value: &Value) -> CallToolResult {
        let taken = take(value, &[], 0, &mut page_room(), true);
        let mut part = taken.value.unwrap_or_else(|| json!({}));
        part["complete"] = json!(false);
        part["next_step"] = json!(match self.name.as_str() {
            "create_flow" | "patch_flow" =>
                "Saved, but not everything fits here. Do not repeat this call. Read the draft with get_flow and check all warnings with validate_flow.",
            _ =>
                "The call finished, but its result is shortened. Do not repeat it to see the rest. Read the changed object with the matching get or list tool.",
        });
        complete(part)
    }
}

/// Both copies hold the same data. The text starts with the continuation.
fn complete(value: Value) -> CallToolResult {
    let text = match value.as_object() {
        Some(fields) if value["complete"] == false => {
            let first = ["complete", "next_step", "next_cursor"];
            let mut entries: Vec<_> = fields.iter().collect();
            entries.sort_by_key(|(key, _)| {
                first
                    .iter()
                    .position(|name| name == key)
                    .unwrap_or(first.len())
            });
            let entries: Vec<_> = entries
                .into_iter()
                .map(|(key, item)| format!("{}:{item}", json!(key)))
                .collect();
            format!("{{{}}}", entries.join(","))
        }
        _ => value.to_string(),
    };
    let mut result = CallToolResult::structured(value);
    result.content = vec![ContentBlock::text(text)];
    result
}

/// A tool result instead of a protocol error: not every client shows the
/// message of a protocol error to its model.
pub(crate) fn failure(message: &str) -> CallToolResult {
    let end = chunk_end(message, 0);
    let mut text = message[..end].to_owned();
    if end < message.len() {
        text.push_str("… (shortened)");
    }
    CallToolResult::error(vec![ContentBlock::text(text)])
}

pub(crate) fn failure_from(error: ErrorData) -> CallToolResult {
    let mut text = error.message.into_owned();
    if let Some(data) = error.data.filter(|data| !data.is_null()) {
        text = format!("{text} {data}");
    }
    failure(&text)
}

/// Continue JSON and text resources through their URI.
pub(crate) fn resource(
    uri: &str,
    mime: &str,
    text: String,
    cursor: Option<&str>,
) -> Result<String, ErrorData> {
    let invalid = || {
        ErrorData::invalid_params(
            "invalid resource cursor; read the resource again without cursor",
            None,
        )
    };
    let path = match cursor {
        Some(cursor) => cursor
            .split('-')
            .map(|index| index.parse().ok())
            .collect::<Option<Vec<usize>>>()
            .ok_or_else(invalid)?,
        None => Vec::new(),
    };
    let next = |rest: &[usize]| {
        let rest = rest
            .iter()
            .map(usize::to_string)
            .collect::<Vec<_>>()
            .join("-");
        format!(
            "{uri}{}cursor={rest}",
            if uri.contains('?') { '&' } else { '?' }
        )
    };
    if mime != "application/json" {
        let offset = path.first().copied().unwrap_or(0);
        if path.len() > 1 || offset > text.len() || !text.is_char_boundary(offset) {
            return Err(invalid());
        }
        let end = chunk_end(&text, offset);
        let mut part = text[offset..end].to_owned();
        if end < text.len() {
            part.push_str(&format!("\n\n[Incomplete. Continue with {}]", next(&[end])));
        }
        return Ok(part);
    }
    let value: Value = serde_json::from_str(&text)
        .map_err(|_| ErrorData::internal_error("invalid resource", None))?;
    if path.is_empty() && fits(&value) {
        return Ok(text);
    }
    location(&value, &path, 0).ok_or_else(invalid)?;
    let mut room = page_room();
    room.take(Size {
        bytes: uri.len(),
        chars: uri.len(),
    });
    let taken = take(&value, &path, 0, &mut room, true);
    let mut part = taken.value.unwrap_or_else(|| json!({}));
    if let Some((place, _)) = location(&value, &path, 0).filter(|(place, _)| !place.is_empty()) {
        let place = place.trim_start_matches('.');
        part["continues_at"] = json!(&place[..place.floor_char_boundary(200)]);
    }
    if let Some(rest) = taken.rest {
        part["complete"] = json!(false);
        part["next_uri"] = json!(next(&rest));
    }
    Ok(part.to_string())
}

#[cfg(test)]
#[path = "budget_tests.rs"]
mod tests;
