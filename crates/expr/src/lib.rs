//! Bounded expressions for node configuration.
//!
//! * Templates interpolate `{{ … }}` placeholders: `"Hi {{ $json.user.name }}"`.
//!   A string that is exactly one placeholder keeps the JSON type of the value.
//! * Placeholders support paths, operators, literals and a fixed function
//!   library. They cannot call arbitrary code.
//! * Conditions are structured data ([`ConditionGroup`]) rather than text, so
//!   the UI can render them as forms.

mod catalog;
mod condition;
pub mod date_formats;
mod eval;
mod functions;
pub use functions::call as call_function;
mod parser;
/// The syntax tree, for callers that translate expressions instead of evaluating them.
pub mod syntax {
    pub use crate::parser::{Expr, Op, parse};
}
mod random;
mod slug;
pub use slug::{SlugLanguage, slug};

pub use chrono_tz::Tz;
pub use condition::{
    Combinator, Condition, ConditionGroup, Operator, Patterns as ConditionPatterns,
    catalogue as condition_operators,
};
pub use eval::CompiledExpression;
pub use functions::{
    FUNCTIONS, clock_instant, clock_text, compare, date, format_date, normalize_whole_number,
    shift_days, value_size,
};

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum ExprError {
    #[error("unclosed `{{{{` in template")]
    Unclosed,
    #[error("invalid expression `{0}`")]
    Syntax(String),
    #[error("unknown variable `{0}` (use $json, $input, $run, $vars, $now or $itemIndex)")]
    UnknownRoot(String),
    #[error("invalid regular expression: {0}")]
    Regex(String),
    #[error("{0}")]
    Evaluation(String),
    #[error("expression limit exceeded: {0}")]
    Limit(&'static str),
}

/// One item in a node's persisted output. The surrounding map keys by node ID.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ItemOrigin(pub String, pub usize);

/// A missing entry means unavailable; `None` means more than one origin.
pub type ItemLineage = BTreeMap<String, Option<ItemOrigin>>;
pub type LinkedOutputs = BTreeMap<String, BTreeMap<String, Vec<Value>>>;

#[derive(Debug, Clone, Copy)]
pub struct LinkedItems<'a> {
    pub lineage: &'a [ItemLineage],
    pub outputs: &'a LinkedOutputs,
}

/// Values a template can reference while processing one item.
#[derive(Debug, Clone, Copy)]
pub struct Scope<'a> {
    /// The current item.
    pub json: &'a Value,
    /// All items of the node's input.
    pub input: &'a [Value],
    pub item_index: usize,
    /// Index of the first supplied lineage row in a paged expression preview.
    pub lineage_offset: usize,
    pub run_id: &'a str,
    pub run_input: &'a Value,
    pub variables: &'a Value,
    /// Only statically requested keys. A present null includes a lookup miss.
    pub kv: Option<&'a BTreeMap<String, Value>>,
    /// Resolved once for this draft preview or run snapshot.
    pub timezone: Tz,
    /// Only referenced, bounded output from this execution.
    pub node_outputs: Option<&'a BTreeMap<String, Vec<Value>>>,
    pub linked_items: Option<LinkedItems<'a>>,
}

impl<'a> Scope<'a> {
    /// Scope for nodes that do not iterate over items.
    pub fn bare(run_id: &'a str, run_input: &'a Value) -> Self {
        static NULL: Value = Value::Null;
        Self {
            json: &NULL,
            input: &[],
            item_index: 0,
            lineage_offset: 0,
            run_id,
            run_input,
            variables: &NULL,
            kv: None,
            timezone: chrono_tz::UTC,
            node_outputs: None,
            linked_items: None,
        }
    }

    pub fn item(self, json: &'a Value, input: &'a [Value], item_index: usize) -> Self {
        Self {
            json,
            input,
            item_index,
            ..self
        }
    }

    fn node_items(&self, id: &str) -> Result<&'a [Value], ExprError> {
        self.node_outputs
            .and_then(|nodes| nodes.get(id))
            .map(Vec::as_slice)
            .ok_or_else(|| ExprError::Evaluation(format!("output of node `{id}` is unavailable")))
    }

    fn node_item(&self, id: &str) -> Result<&'a Value, ExprError> {
        let items = self.node_items(id)?;
        Ok(match items {
            [only] => only,
            items => items.get(self.item_index).unwrap_or(&Value::Null),
        })
    }

    fn linked_item(&self, id: &str) -> Result<&'a Value, ExprError> {
        let unavailable =
            || ExprError::Evaluation(format!("linked item from node `{id}` is unavailable"));
        let index = self
            .item_index
            .checked_sub(self.lineage_offset)
            .ok_or_else(unavailable)?;
        if self.input.get(index).is_none() {
            return Err(unavailable());
        }
        let linked = self.linked_items.ok_or_else(unavailable)?;
        let origin = linked
            .lineage
            .get(index)
            .and_then(|row| row.get(id))
            .ok_or_else(unavailable)?;
        let ItemOrigin(port, index) = origin.as_ref().ok_or_else(|| {
            ExprError::Evaluation(format!("linked item from node `{id}` is ambiguous"))
        })?;
        linked
            .outputs
            .get(id)
            .and_then(|ports| ports.get(port))
            .and_then(|items| items.get(*index))
            .ok_or_else(unavailable)
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Accessor {
    Key(String),
    Index(usize),
}

/// Whether `s` contains a placeholder.
pub fn is_template(s: &str) -> bool {
    s.contains("{{")
}

/// Inspect the source, never the rendered string. A value from `$json` can
/// look exactly like a clock or even contain the text `{{ $now }}`.
pub fn is_direct_clock(source: &str) -> bool {
    let source = source.trim();
    if source == "$now" || source == "now()" {
        return true;
    }
    let Some(inner) = source.strip_prefix("{{").and_then(|s| s.strip_suffix("}}")) else {
        return false;
    };
    let inner = inner.trim();
    match inner {
        "$now" | "now()" => true,
        _ if inner.starts_with("now") || inner.starts_with('(') => match parser::parse(inner) {
            Ok(parser::Expr::Variable("$now")) => true,
            Ok(parser::Expr::Call("now", None, args)) => args.is_empty(),
            _ => false,
        },
        _ => false,
    }
}

#[test]
fn clock_must_be_the_entire_source() {
    for source in [
        "$now",
        "now()",
        " {{ $now }} ",
        "{{now( )}}",
        "{{ ($now) }}",
    ] {
        assert!(is_direct_clock(source), "{source}");
    }
    for source in [
        "{{ $json.now }}",
        "{{ '$now' }}",
        "{{ $now }}Z",
        "{{ $now }}{{ $now }}",
        "{{ $now.sub(1, 'day') }}",
        "{{ formatDate($now, '%FT%TZ') }}",
        "{{ now(42) }}",
        "{{ $now",
        "{{ ($now) + 'x' }}",
    ] {
        assert!(!is_direct_clock(source), "{source}");
    }
}

/// Renders a template. A template consisting of a single placeholder (and
/// surrounding whitespace) returns the referenced value with its JSON type;
/// otherwise the result is a string.
pub fn render(template: &str, scope: &Scope) -> Result<Value, ExprError> {
    render_at(template, scope, chrono::Utc::now())
}

/// Check every placeholder with the same parser and limits used for rendering.
pub fn check_template(template: &str) -> Result<(), ExprError> {
    render_with(template, |expression| {
        check_syntax(expression)?;
        Ok(Value::Null)
    })
    .map(drop)
}

/// Reject missing and structured substitutions before interpolation can
/// turn them into text, including inside mixed literal/expression templates.
pub fn render_scalar_text(template: &str, scope: &Scope) -> Result<String, ExprError> {
    let now = chrono::Utc::now();
    let value = render_with(template, |expression| {
        let value = evaluate_at(expression, scope, now)?;
        match value {
            Value::String(_) | Value::Number(_) | Value::Bool(_) => Ok(value),
            _ => Err(ExprError::Evaluation("expected a scalar value".into())),
        }
    })?;
    Ok(to_text(&value))
}

fn render_at(
    template: &str,
    scope: &Scope,
    now: chrono::DateTime<chrono::Utc>,
) -> Result<Value, ExprError> {
    render_with(template, |expression| evaluate_at(expression, scope, now))
}

fn render_with(
    template: &str,
    mut evaluate: impl FnMut(&str) -> Result<Value, ExprError>,
) -> Result<Value, ExprError> {
    let trimmed = template.trim();
    if !is_template(template) {
        return Ok(Value::String(template.to_owned()));
    }
    if let Some(inner) = trimmed.strip_prefix("{{") {
        let end = placeholder_end(inner).ok_or(ExprError::Unclosed)?;
        if end + 2 == inner.len() {
            return evaluate(&inner[..end]);
        }
    }
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    let mut count = 0;
    while let Some(start) = rest.find("{{") {
        count += 1;
        if count > 128 {
            return Err(ExprError::Limit("template placeholder count"));
        }
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let end = placeholder_end(after).ok_or(ExprError::Unclosed)?;
        let value = evaluate(&after[..end])?;
        functions::value_size(&value)?;
        push_display(&mut out, &value);
        if out.len() > functions::MAX_BYTES {
            return Err(ExprError::Limit("rendered text size"));
        }
        rest = &after[end + 2..];
    }
    if out.len().saturating_add(rest.len()) > functions::MAX_BYTES {
        return Err(ExprError::Limit("rendered text size"));
    }
    out.push_str(rest);
    Ok(Value::String(out))
}

/// Locate the failing placeholder without guessing offsets from the error message.
pub fn syntax_range(source: &str, error: &ExprError) -> Option<(u32, u32)> {
    let mut rest = source;
    let range = |start: usize, s: &str| {
        let offset = source[..start].encode_utf16().count() as u32;
        (offset, offset + s.encode_utf16().count() as u32)
    };
    if !is_template(source) {
        return matches!(error, ExprError::Syntax(_))
            .then(|| range(source.len() - source.trim_start().len(), source.trim()));
    }
    while let Some(i) = rest.find("{{") {
        let open = source.len() - rest.len() + i;
        let after = &rest[i + 2..];
        let Some(end) = placeholder_end(after) else {
            return matches!(error, ExprError::Unclosed).then(|| range(open, &rest[i..]));
        };
        let expr = after[..end].trim();
        if matches!(error, ExprError::Syntax(s) if s == expr) {
            return Some(if expr.is_empty() {
                range(open, &rest[i..i + end + 4])
            } else {
                range(open + 2 + end - after[..end].trim_start().len(), expr)
            });
        }
        rest = &after[end + 2..];
    }
    None
}

fn placeholder_end(input: &str) -> Option<usize> {
    let mut quote = None;
    let mut escape = false;
    let mut braces = 0usize;
    let mut chars = input.char_indices().peekable();
    while let Some((offset, ch)) = chars.next() {
        if let Some(delimiter) = quote {
            if escape {
                escape = false;
            } else if ch == '\\' {
                escape = true;
            } else if ch == delimiter {
                quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => quote = Some(ch),
            '{' => braces += 1,
            '}' if braces == 0 && chars.peek().is_some_and(|(_, next)| *next == '}') => {
                return Some(offset);
            }
            '}' => braces = braces.saturating_sub(1),
            _ => {}
        }
    }
    None
}

/// Rewrite expressions inside templates without evaluating them.
pub fn map_templates(
    source: &str,
    mut map: impl FnMut(&str) -> String,
) -> Result<String, ExprError> {
    let mut output = String::new();
    let mut remaining = source;
    while let Some(start) = remaining.find("{{") {
        output.push_str(&remaining[..start + 2]);
        let inner = &remaining[start + 2..];
        let end = placeholder_end(inner).ok_or(ExprError::Unclosed)?;
        output.push_str(&map(&inner[..end]));
        output.push_str("}}");
        remaining = &inner[end + 2..];
    }
    output.push_str(remaining);
    Ok(output)
}

pub fn check_syntax(expression: &str) -> Result<(), ExprError> {
    parser::parse(expression).map(|_| ())
}

/// Finds literal node IDs in reference expressions across a node's configuration.
pub fn referenced_nodes(config: &Value) -> BTreeSet<String> {
    let references = node_references(config);
    references
        .positional
        .into_iter()
        .chain(references.linked)
        .collect()
}

#[derive(Default)]
pub struct NodeReferences {
    pub positional: BTreeSet<String>,
    pub linked: BTreeSet<String>,
    pub kv: BTreeSet<String>,
}

/// Inspect source expressions only. Never feed sample items or rendered
/// templates back into the reference collector.
pub fn kv_references(kind: &str, config: &Value) -> Result<BTreeSet<String>, ExprError> {
    fn visit(value: &Value, refs: &mut NodeReferences, raw: bool) -> Result<(), ExprError> {
        match value {
            Value::String(s) if s.contains("kv") && s.contains('(') => {
                if raw && !is_template(s) {
                    eval::collect_refs(s, refs)?;
                } else {
                    let mut rest = s.as_str();
                    while let Some((_, body)) = rest.split_once("{{") {
                        let end = placeholder_end(body).ok_or(ExprError::Unclosed)?;
                        if body[..end].contains("kv") {
                            eval::collect_refs(body[..end].trim(), refs)?;
                        }
                        rest = &body[end + 2..];
                    }
                }
            }
            Value::Array(values) => {
                for v in values {
                    visit(v, refs, raw)?
                }
            }
            Value::Object(map) => {
                for (k, v) in map {
                    visit(v, refs, k == "expression")?
                }
            }
            _ => {}
        }
        Ok(())
    }
    let mut refs = NodeReferences::default();
    match kind {
        "core.note" | "core.group" => {}
        "core.code" => visit(&config["$expressions"], &mut refs, false)?,
        "core.mapFields" => {
            visit(&config["$expressions"], &mut refs, false)?;
            if let Some(rules) = config["rules"].as_array() {
                for rule in rules {
                    visit(&rule["expr"], &mut refs, false)?;
                    visit(&rule["transforms"], &mut refs, false)?;
                }
            }
        }
        "core.kvStore" => {
            visit(&config["key"], &mut refs, false)?;
            if config["operation"] == "set" && config["valueType"] != "null" {
                let value = &config["value"];
                // JSON entered in the code editor can contain escaped quotes.
                if let Some(s) = value.as_str()
                    && !matches!(
                        config["valueType"].as_str(),
                        Some("text" | "date" | "datetime")
                    )
                    && s.contains("kv")
                    && let Ok(parsed) = serde_json::from_str::<Value>(s)
                {
                    visit(&parsed, &mut refs, false)?;
                } else {
                    visit(value, &mut refs, false)?;
                }
            }
            if matches!(config["operation"].as_str(), Some("set" | "delete"))
                && config["condition"] == "revision"
            {
                visit(&config["revision"], &mut refs, false)?;
            }
        }
        _ => visit(config, &mut refs, kind.is_empty())?,
    }
    if !refs.kv.is_empty() && kind.starts_with("trigger.") {
        return Err(ExprError::Evaluation(
            "kv() is unavailable in trigger registration".into(),
        ));
    }
    Ok(refs.kv)
}

#[test]
fn kv_exists_ignores_hidden_write_expressions() {
    let config = serde_json::json!({
        "operation":"exists","key":"{{ kv('current.key') }}",
        "condition":"revision","revision":"{{ kv('unused.revision') }}",
        "value":"{{ kv('unused.value') }}"
    });
    assert_eq!(
        kv_references("core.kvStore", &config).unwrap(),
        BTreeSet::from(["current.key".into()])
    );
}

#[test]
fn kv_literal_references_and_typed_reads() {
    let config = serde_json::json!({"field":"{{ kv('orders.size') ?? 25 }}","nested":["{{ kv('orders.size') }}"]});
    assert_eq!(kv_references("core.set", &config).unwrap().len(), 1);
    assert!(kv_references("core.code", &config).unwrap().is_empty());
    assert!(kv_references("trigger.webhook", &config).is_err());
    let literals = serde_json::json!({"rules":[{"literal":"{{ kv('ignored') }}"}]});
    assert!(
        kv_references("core.mapFields", &literals)
            .unwrap()
            .is_empty()
    );
    let many = Value::Array(
        (0..33)
            .map(|i| Value::String(format!("{{{{ kv('k{i}') }}}}")))
            .collect(),
    );
    assert!(matches!(
        kv_references("core.set", &many),
        Err(ExprError::Limit(_))
    ));
    assert!(kv_references("", &Value::from("kv($json.key)")).is_err());
    let keys = BTreeMap::from([
        ("orders.size".into(), Value::from(0)),
        ("missing".into(), Value::Null),
    ]);
    let mut scope = Scope::bare("", &Value::Null);
    assert!(evaluate("kv('missing')", &scope).is_err());
    scope.kv = Some(&keys);
    assert_eq!(evaluate("kv('orders.size') ?? 25", &scope).unwrap(), 0);
    assert_eq!(evaluate("kv('missing') ?? 25", &scope).unwrap(), 25);
}

pub fn node_references(config: &Value) -> NodeReferences {
    fn visit(config: &Value, nodes: &mut NodeReferences) {
        match config {
            Value::String(template) if template.contains('$') && template.contains('(') => {
                let mut rest = template.as_str();
                while let Some((_, after)) = rest.split_once("{{") {
                    let Some(end) = placeholder_end(after) else {
                        break;
                    };
                    // Report syntax errors at evaluation time, under the node's error policy.
                    let _ = eval::collect_refs(after[..end].trim(), nodes);
                    rest = &after[end + 2..];
                }
            }
            Value::Array(values) => values.iter().for_each(|value| visit(value, nodes)),
            Value::Object(values) => values.values().for_each(|value| visit(value, nodes)),
            _ => {}
        }
    }
    let mut nodes = NodeReferences::default();
    visit(config, &mut nodes);
    nodes
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct NodeRename {
    pub source: String,
    /// At least one reference now uses the new ID.
    pub renamed: bool,
    /// An expression mentions the old ID but could not be read.
    pub unresolved: bool,
}

/// Point literal `$('from')` references in a template at `to`, keeping every
/// other byte. `to` must not need escaping inside a string literal.
pub fn rename_node(template: &str, from: &str, to: &str) -> NodeRename {
    let mut result = NodeRename::default();
    let mut rest = template;
    while let Some(start) = rest.find("{{") {
        let (before, after) = rest.split_at(start + 2);
        result.source.push_str(before);
        let Some(end) = placeholder_end(after) else {
            result.unresolved |= after.contains(from);
            rest = after;
            break;
        };
        let body = &after[..end];
        rest = &after[end..];
        let mut references = NodeReferences::default();
        if eval::collect_refs(body.trim(), &mut references).is_err() {
            result.unresolved |= body.contains(from);
            result.source.push_str(body);
            continue;
        }
        if !references.positional.contains(from) && !references.linked.contains(from) {
            result.source.push_str(body);
            continue;
        }
        let ranges = parser::node_literals(body, from).unwrap_or_default();
        result.unresolved |= ranges.is_empty();
        let mut copied = 0;
        for range in ranges {
            let quote = &body[range.start..=range.start];
            result.source.push_str(&body[copied..range.start]);
            result.source.extend([quote, to, quote]);
            copied = range.end;
            result.renamed = true;
        }
        result.source.push_str(&body[copied..]);
    }
    result.source.push_str(rest);
    result
}

#[cfg(test)]
#[test]
fn renames_only_literal_node_references() {
    let cases = [
        ("{{ $('http1').item.id }}", "{{ $('call').item.id }}"),
        (
            "{{$( \"http1\" ).linked().a}}",
            "{{$( \"call\" ).linked().a}}",
        ),
        (
            "a {{ $('http1').first().x + $('http10').item.x }} b {{ [$('http1').all()] }}",
            "a {{ $('call').first().x + $('http10').item.x }} b {{ [$('call').all()] }}",
        ),
        (
            "{{ {\"a\": $('http1',).item} }} $('http1')",
            "{{ {\"a\": $('call',).item} }} $('http1')",
        ),
    ];
    for (source, expected) in cases {
        let result = rename_node(source, "http1", "call");
        assert_eq!(result.source, expected);
        assert!(result.renamed && !result.unresolved, "{source}");
    }
    for source in [
        "$('http1')",
        "{{ \"$('http1')\" }}",
        "{{ $json.http1 }}",
        "{{ $('http10').item }}",
        "{{ $json.é }} ü",
    ] {
        let result = rename_node(source, "http1", "call");
        assert_eq!(result.source, source);
        assert!(!result.renamed && !result.unresolved, "{source}");
    }
    for source in [
        "{{ $('http1').item + }}",
        "{{ $('http1').item",
        "{{ $(http1) }}",
    ] {
        let result = rename_node(source, "http1", "call");
        assert_eq!(result.source, source);
        assert!(result.unresolved, "{source}");
    }
    let mixed = rename_node("{{ $('http1' }} {{ $('http1').item }}", "http1", "call");
    assert_eq!(mixed.source, "{{ $('http1' }} {{ $('call').item }}");
    assert!(mixed.renamed && mixed.unresolved);
    assert_eq!(
        rename_node("{{ $('it\\'s ü').item }}", "it's ü", "ok").source,
        "{{ $('ok').item }}"
    );
}

#[cfg(test)]
#[test]
fn named_node_numbers_in_typed_fields_and_text() {
    use serde_json::json;
    let rows = [json!({"id":999}), json!({"id":999})];
    for (id, text) in [
        (json!(1543), "1543"),
        (json!(1543.0), "1543.0"),
        (json!(1543.7), "1543.7"),
        (json!("001543"), "001543"),
    ] {
        let outputs = BTreeMap::from([("validateId".into(), vec![json!({"id":id})])]);
        let mut scope = Scope::bare("test", &Value::Null);
        scope.node_outputs = Some(&outputs);
        let selected = scope.item(&rows[1], &rows, 1);
        assert_eq!(
            render("{{ $('validateId').item.id }}", &selected).unwrap(),
            id
        );
        assert_eq!(
            render_string("Bookmark {{ $('validateId').item.id }}", &selected).unwrap(),
            format!("Bookmark {text}")
        );
        assert_eq!(
            render_string(
                "https://bookmarks.example.test/api/bookmarks/{{ $('validateId').item.id }}/",
                &selected
            )
            .unwrap(),
            format!("https://bookmarks.example.test/api/bookmarks/{text}/")
        );
    }
}

#[cfg(test)]
#[test]
fn linked_items_distinguish_ancestry_from_position() {
    use serde_json::json;

    let rows = vec![json!({"n": 1}), json!({"n": 2})];
    let lineage = [
        ItemLineage::from([("source".into(), Some(ItemOrigin("true".into(), 1)))]),
        ItemLineage::from([("source".into(), None)]),
    ];
    let outputs = LinkedOutputs::from([(
        "source".into(),
        BTreeMap::from([("true".into(), rows.clone())]),
    )]);
    let positional = BTreeMap::from([("source".into(), rows.clone())]);
    let mut scope = Scope::bare("test", &Value::Null);
    scope.node_outputs = Some(&positional);
    scope.linked_items = Some(LinkedItems {
        lineage: &lineage,
        outputs: &outputs,
    });
    let link = "{{ $('source').linked().n }}";
    assert_eq!(render(link, &scope.item(&rows[0], &rows, 0)).unwrap(), 2);
    assert_eq!(
        render("{{ $('source').item.n }}", &scope.item(&rows[0], &rows, 0)).unwrap(),
        1
    );
    assert!(
        render(link, &scope)
            .unwrap_err()
            .to_string()
            .contains("unavailable")
    );
    assert!(
        render(link, &scope.item(&rows[1], &rows, 1))
            .unwrap_err()
            .to_string()
            .contains("ambiguous")
    );
    let refs = node_references(&json!([link, "{{ $('other').all() }}"]));
    assert_eq!(refs.linked, BTreeSet::from(["source".into()]));
    assert_eq!(refs.positional, BTreeSet::from(["other".into()]));
}

#[cfg(test)]
#[test]
fn endpoint_selectors_leave_position_and_unavailable_output_semantics_intact() {
    use serde_json::json;

    let rows = [json!({"n": 1}), json!({"n": 2}), json!({"n": 3})];
    let outputs = BTreeMap::from([
        ("rows".into(), rows.to_vec()),
        ("single".into(), vec![rows[0].clone()]),
        ("empty".into(), vec![]),
    ]);
    let mut scope = Scope::bare("test", &Value::Null);
    scope.node_outputs = Some(&outputs);
    let selected = scope.item(&rows[1], &rows, 1);
    for (expression, expected) in [
        ("$input.first().n", json!(1)),
        ("$input.last().n", json!(3)),
        ("$input[1].n", json!(2)),
        ("$('rows').first().n", json!(1)),
        ("$('rows').last().n", json!(3)),
        ("$('rows').item.n", json!(2)),
        ("$('single').item.n", json!(1)),
        ("$('single').last().n", json!(1)),
        ("$('empty').first()", Value::Null),
        ("$('empty').last()", Value::Null),
    ] {
        assert_eq!(
            evaluate(expression, &selected).unwrap(),
            expected,
            "{expression}"
        );
    }
    assert_eq!(evaluate("$input.first()", &scope).unwrap(), Value::Null);
    assert_eq!(evaluate("$input.last()", &scope).unwrap(), Value::Null);
    assert_eq!(
        evaluate("$('missing').first()", &scope).unwrap_err(),
        ExprError::Evaluation("output of node `missing` is unavailable".into())
    );
    assert!(evaluate("$('rows').last(1)", &scope).is_err());
    assert!(evaluate("$input.first(1)", &scope).is_err());

    let mut large = vec![Value::Null; functions::MAX_ITEMS + 1];
    large[0] = json!("begin");
    *large.last_mut().unwrap() = json!("end");
    let scope = scope.item(&large[0], &large, 0);
    assert_eq!(
        evaluate("first($input)", &scope).unwrap_err(),
        ExprError::Limit("collection size")
    );
    assert_eq!(evaluate("$input.first()", &scope).unwrap(), "begin");
    assert_eq!(evaluate("$input.last()", &scope).unwrap(), "end");
}

/// Renders a template and converts the result to text.
pub fn render_string(template: &str, scope: &Scope) -> Result<String, ExprError> {
    Ok(to_text(&render(template, scope)?))
}

/// Renders every string inside a JSON value.
pub fn render_value(value: &Value, scope: &Scope) -> Result<Value, ExprError> {
    let now = chrono::Utc::now();
    render_value_with(value, &mut |template| render_at(template, scope, now))
}

/// Render JSON while charging each expanded value before assembling the result.
/// The caller also bounds static template data and the final serialized payload.
pub fn render_bounded_value(
    value: &Value,
    scope: &Scope,
    mut remaining_bytes: usize,
) -> Result<Value, ExprError> {
    let now = chrono::Utc::now();
    render_value_with(value, &mut |template| {
        let rendered = render_at(template, scope, now)?;
        let bytes = serde_json::to_vec(&rendered)
            .expect("JSON values serialize")
            .len();
        remaining_bytes = remaining_bytes
            .checked_sub(bytes)
            .ok_or(ExprError::Limit("rendered JSON data size"))?;
        Ok(rendered)
    })
}

/// Render filter operands without treating missing expression results as empty
/// text or JSON null. Literal JSON null is still valid.
pub fn render_required_value(
    value: &Value,
    scope: &Scope,
    mut remaining_bytes: usize,
) -> Result<Value, ExprError> {
    let now = chrono::Utc::now();
    render_value_with(value, &mut |template| {
        render_with(template, |expression| {
            let result = evaluate_at(expression, scope, now)?;
            if result.is_null() {
                return Err(ExprError::Evaluation(
                    "filter expression returned no value".into(),
                ));
            }
            // Charge each expansion before assembling a collection of rendered values.
            remaining_bytes = remaining_bytes
                .checked_sub(
                    serde_json::to_vec(&result)
                        .expect("JSON values serialize")
                        .len(),
                )
                .ok_or(ExprError::Limit("64 KiB of rendered filter data"))?;
            Ok(result)
        })
    })
}

fn render_value_with(
    value: &Value,
    render: &mut impl FnMut(&str) -> Result<Value, ExprError>,
) -> Result<Value, ExprError> {
    Ok(match value {
        Value::String(s) if is_template(s) => render(s)?,
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|v| render_value_with(v, render))
                .collect::<Result<_, _>>()?,
        ),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| Ok((k.clone(), render_value_with(v, render)?)))
                .collect::<Result<_, ExprError>>()?,
        ),
        other => other.clone(),
    })
}

/// Text form used when a value is interpolated: strings verbatim, null as
/// empty, everything else as JSON.
pub fn to_text(value: &Value) -> String {
    let mut out = String::new();
    push_display(&mut out, value);
    out
}

fn push_display(out: &mut String, value: &Value) {
    match value {
        Value::Null => {}
        Value::String(s) => out.push_str(s),
        other => out.push_str(&other.to_string()),
    }
}

pub fn evaluate(expr: &str, scope: &Scope) -> Result<Value, ExprError> {
    evaluate_at(expr, scope, chrono::Utc::now())
}

fn evaluate_at(
    expr: &str,
    scope: &Scope,
    now: chrono::DateTime<chrono::Utc>,
) -> Result<Value, ExprError> {
    let expr = expr.trim();
    if expr.len() > parser::EXPRESSION_LIMIT {
        return Err(ExprError::Limit("expression length"));
    }
    // Keep the most common expression allocation-free until the final value.
    if let Some(tail) = expr.strip_prefix("$json.") {
        let mut value = Some(scope.json);
        let simple = tail.split('.').all(|field| {
            if field.is_empty() || !field.chars().all(parser::identifier_char) {
                return false;
            }
            value = value.and_then(|value| value.get(field));
            true
        });
        if simple {
            return Ok(value.cloned().unwrap_or(Value::Null));
        }
    }
    let Ok((root, accessors)) = parse_path(expr) else {
        return eval::evaluate(expr, scope, now);
    };
    let mut path = accessors.iter();
    match root.as_str() {
        "$json" => Ok(lookup(scope.json, path).cloned().unwrap_or(Value::Null)),
        "$vars" => Ok(lookup(scope.variables, path)
            .cloned()
            .unwrap_or(Value::Null)),
        "$input" => match path.next() {
            None => Ok(Value::Array(scope.input.to_vec())),
            Some(Accessor::Index(i)) => Ok(scope
                .input
                .get(*i)
                .and_then(|item| lookup(item, path))
                .cloned()
                .unwrap_or(Value::Null)),
            Some(Accessor::Key(k)) if k == "length" => Ok(scope.input.len().into()),
            Some(Accessor::Key(_)) => Err(ExprError::Syntax(expr.into())),
        },
        "$run" => match path.next() {
            Some(Accessor::Key(k)) if k == "input" => Ok(lookup(scope.run_input, path)
                .cloned()
                .unwrap_or(Value::Null)),
            Some(Accessor::Key(k)) if k == "id" => Ok(scope.run_id.into()),
            _ => Err(ExprError::Syntax(expr.into())),
        },
        "$now" => Ok(functions::clock_text(now, scope.timezone)),
        "$itemIndex" => Ok(scope.item_index.into()),
        "$value" | "$index" => eval::evaluate(expr, scope, now),
        other => Err(ExprError::UnknownRoot(other.into())),
    }
}

#[cfg(test)]
#[test]
fn variables_work_in_paths_and_composed_expressions() {
    let variables = serde_json::json!({"service-url":"https://example.invalid","tries":2});
    let mut scope = Scope::bare("test", &Value::Null);
    scope.variables = &variables;
    assert_eq!(
        render("{{ $vars['service-url'] }}", &scope).unwrap(),
        variables["service-url"]
    );
    assert_eq!(render("{{ $vars.tries + 1 }}", &scope).unwrap(), 3);
    assert!(render("{{ $vars.missing }}", &scope).unwrap().is_null());
}

fn lookup<'v, 'p>(
    mut value: &'v Value,
    path: impl Iterator<Item = &'p Accessor>,
) -> Option<&'v Value> {
    for accessor in path {
        value = match accessor {
            Accessor::Key(k) => value.get(k.as_str())?,
            Accessor::Index(i) => value.get(*i)?,
        };
    }
    Some(value)
}

fn parse_path(expr: &str) -> Result<(String, Vec<Accessor>), ExprError> {
    let syntax = || ExprError::Syntax(expr.to_owned());
    let chars: Vec<char> = expr.chars().collect();
    let mut i = 0;
    let ident = |i: &mut usize| {
        let start = *i;
        while *i < chars.len()
            && (chars[*i].is_alphanumeric() || chars[*i] == '_' || chars[*i] == '$')
        {
            *i += 1;
        }
        chars[start..*i].iter().collect::<String>()
    };
    if chars.first() != Some(&'$') {
        return Err(syntax());
    }
    let root = ident(&mut i);
    let mut accessors = Vec::new();
    while i < chars.len() {
        match chars[i] {
            '.' => {
                i += 1;
                let key = ident(&mut i);
                if key.is_empty() {
                    return Err(syntax());
                }
                accessors.push(Accessor::Key(key));
            }
            '[' => {
                i += 1;
                let close = chars[i..]
                    .iter()
                    .position(|c| *c == ']')
                    .ok_or_else(syntax)?
                    + i;
                let inner: String = chars[i..close].iter().collect::<String>();
                let inner = inner.trim();
                let quoted = inner
                    .strip_prefix('"')
                    .and_then(|s| s.strip_suffix('"'))
                    .or_else(|| inner.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')));
                accessors.push(match quoted {
                    Some(key) => Accessor::Key(key.to_owned()),
                    None => Accessor::Index(inner.parse().map_err(|_| syntax())?),
                });
                i = close + 1;
            }
            c if c.is_whitespace() => i += 1,
            _ => return Err(syntax()),
        }
    }
    Ok((root, accessors))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn with<T>(json: Value, f: impl FnOnce(&Scope) -> T) -> T {
        let input = vec![json.clone(), json!({ "n": 2 })];
        let run_input = json!({ "token": "abc" });
        let scope = Scope::bare("run-1", &run_input).item(&input[0], &input, 0);
        f(&scope)
    }

    #[test]
    fn single_placeholder_keeps_type() {
        with(json!({ "user": { "age": 42, "tags": ["a", "b"] } }), |s| {
            assert_eq!(render("{{ $json.user.age }}", s).unwrap(), json!(42));
            assert_eq!(render(" {{$json.user.tags[1]}} ", s).unwrap(), json!("b"));
            assert_eq!(
                render("{{ $json[\"user\"]['age'] }}", s).unwrap(),
                json!(42)
            );
            assert_eq!(render("{{ $json.missing.deep }}", s).unwrap(), Value::Null);
        });
    }

    #[test]
    fn interpolates_text() {
        with(json!({ "name": "Ada", "n": 3, "o": { "a": 1 } }), |s| {
            assert_eq!(
                render_string(
                    "Hi {{ $json.name }} ({{ $json.n }}) {{ $json.o }}{{ $json.x }}!",
                    s
                )
                .unwrap(),
                r#"Hi Ada (3) {"a":1}!"#
            );
            assert_eq!(render("plain", s).unwrap(), json!("plain"));
        });
    }

    #[test]
    fn other_roots() {
        with(json!({}), |s| {
            assert_eq!(render("{{ $run.input.token }}", s).unwrap(), json!("abc"));
            assert_eq!(render("{{ $run.id }}", s).unwrap(), json!("run-1"));
            assert_eq!(render("{{ $input[1].n }}", s).unwrap(), json!(2));
            assert_eq!(render("{{ $input.length }}", s).unwrap(), json!(2));
            assert_eq!(render("{{ $itemIndex }}", s).unwrap(), json!(0));
            assert!(render("{{ $now }}", s).unwrap().is_string());
        });
    }

    #[test]
    fn rejects_bad_syntax() {
        with(json!({}), |s| {
            assert_eq!(
                render("{{ $env.SECRET }}", s).unwrap_err(),
                ExprError::UnknownRoot("$env".into())
            );
            assert!(matches!(render("{{ 1 + }}", s), Err(ExprError::Syntax(_))));
            assert_eq!(render("a {{ $json.x", s).unwrap_err(), ExprError::Unclosed);
        });
    }

    #[test]
    fn renders_nested_values() {
        with(json!({ "id": 7 }), |s| {
            assert_eq!(
                render_value(&json!({ "q": ["{{ $json.id }}", "x-{{ $json.id }}"] }), s).unwrap(),
                json!({ "q": [7, "x-7"] })
            );
        });
    }
}
