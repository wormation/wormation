mod css;
mod markup;
mod yaml;

use std::{fmt, io};

use async_trait::async_trait;
use serde_json::{Value, json};
use wormation_expr::{is_template, render};

use super::{
    Format, MAX_DEPTH, MAX_ENTRIES, MAX_OUTPUT_BYTES, MAX_TEXT_BYTES, ParseFn, ParseResult,
    config_error, descriptor, execute_items, format_field, object, sized_item, xml_shape_field,
    xml_tree,
};
use crate::{Node, NodeContext, NodeDescriptor, NodeError, NodeResult, util::schema};

const INPUT: &str = "{{ $json }}";
const HTML_DOCTYPE: &str = "<!doctype html>";
const SIZE_ERROR: &str = "generated document exceeds 1 MiB";
const SHAPE_ERROR: &str = "input does not match the target document shape";

pub(super) struct WriteDocument;

#[derive(Clone, Copy)]
pub(super) struct Writer {
    format: Format,
    tree: bool,
}

pub(in crate::builtin) fn write_json(value: &Value) -> ParseResult<String> {
    Writer {
        format: Format::Json,
        tree: false,
    }
    .write(value)
}

pub(super) fn write_xml(value: &Value) -> ParseResult<String> {
    Writer {
        format: Format::Xml,
        tree: false,
    }
    .write(value)
}

impl Writer {
    pub(super) fn target(config: &Value) -> Result<Option<Self>, &'static str> {
        let Some(target) = config.get("targetFormat") else {
            return Ok(None);
        };
        if target == "value" {
            return Ok(None);
        }
        let format = Format::from_config(&json!({"format":target}), "select a Target format")?;
        let tree = format == Format::Xml && xml_tree(config, "targetXmlShape")?;
        Ok(Some(Self { format, tree }))
    }

    pub(super) fn convert(self, value: &Value) -> ParseResult<Value> {
        self.write(value)
            .map(|text| object([("text", Value::String(text))]))
            .map_err(|error| format!("write {}: {error}", self.format.label()))
    }

    fn from_config(config: &Value) -> Result<Self, &'static str> {
        let format = Format::from_config(config, "select a Target format")?;
        let tree = format == Format::Xml && xml_tree(config, "inputFormat")?;
        Ok(Self { format, tree })
    }

    fn write(self, value: &Value) -> ParseResult<String> {
        // A markup tree uses an object and a children array per element, and
        // CSS rules have a similar shape. Bound traversal before serializing.
        InputBudget::default().check(value, 0)?;
        let mut output = Output::default();
        let legacy_xml = self.format == Format::Xml && !self.tree && has_expanded_xml_names(value);
        let parse: ParseFn = match self.format {
            Format::Json => {
                output.json(value)?;
                super::json::parse
            }
            Format::Yaml => {
                yaml::write(value, &mut output)?;
                super::yaml::parse
            }
            Format::Xml if self.tree => {
                markup::write_xml_tree(value, &mut output)?;
                super::xml::parse_tree
            }
            Format::Xml => {
                markup::write_xml_values(value, legacy_xml, &mut output)?;
                super::xml::parse_values
            }
            Format::Html => {
                markup::write_html(value, &mut output)?;
                super::html::parse
            }
            Format::Css => {
                css::write(value, &mut output)?;
                super::css::parse
            }
        };
        let text = output.finish()?;
        if legacy_xml {
            for shorten_keys in [false, true] {
                if super::xml::parse_legacy_values(&text, shorten_keys)
                    .is_ok_and(|parsed| parsed == *value)
                {
                    return Ok(text);
                }
            }
            return Err("target document cannot preserve the supplied structure or values".into());
        }
        if self.format == Format::Html && text.len() + HTML_DOCTYPE.len() <= MAX_TEXT_BYTES {
            // Prefer a standards-mode HTML document. Keep quirks-mode output
            // when needed to reproduce a recovered HTML tree.
            let standards = format!("{HTML_DOCTYPE}{text}");
            if parse(&standards).is_ok_and(|parsed| parsed == *value) {
                return Ok(standards);
            }
        }
        let parsed =
            parse(&text).map_err(|error| format!("generated document cannot be read: {error}"))?;
        if parsed != *value
            && !(self.format == Format::Xml && !self.tree && {
                let mut expected = value.clone();
                flatten_xml_attributes(&mut expected);
                parsed == expected
            })
        {
            return Err("target document cannot preserve the supplied structure or values".into());
        }
        Ok(text)
    }
}

fn has_expanded_xml_names(value: &Value) -> bool {
    match value {
        Value::Object(fields) => fields
            .iter()
            .any(|(key, value)| key.starts_with('{') || has_expanded_xml_names(value)),
        Value::Array(values) => values.iter().any(has_expanded_xml_names),
        _ => false,
    }
}

// Explicit writer attributes stay grouped in the parser only on a collision.
fn flatten_xml_attributes(value: &mut Value) {
    match value {
        Value::Object(fields) => {
            for child in fields.values_mut() {
                flatten_xml_attributes(child);
            }
            if let Some(Value::Object(attrs)) = fields.remove("@attributes") {
                let mut collisions = serde_json::Map::new();
                for (key, value) in attrs {
                    if fields.contains_key(&key) {
                        collisions.insert(key, value);
                    } else {
                        fields.insert(key, value);
                    }
                }
                if !collisions.is_empty() {
                    fields.insert("@attributes".into(), Value::Object(collisions));
                }
            }
        }
        Value::Array(values) => values.iter_mut().for_each(flatten_xml_attributes),
        _ => {}
    }
}

#[async_trait]
impl Node for WriteDocument {
    fn descriptor(&self) -> NodeDescriptor {
        descriptor(
            "core.writeDocument",
            "Write Document",
            "Data",
            "Write a structured value as JSON, YAML, XML, HTML, or CSS text.",
            "file-pen-line",
            schema::form(vec![
                format_field("Target format"),
                schema::with(
                    schema::with(
                        schema::field("value", "Value", "code"),
                        "expression",
                        json!(true),
                    ),
                    "default",
                    json!(INPUT),
                ),
                schema::show_if(
                    xml_shape_field("inputFormat", "XML input format"),
                    "format",
                    &["xml"],
                ),
            ]),
        )
    }

    fn check_config(&self, config: &Value) -> Result<(), String> {
        Writer::from_config(config)?;
        Ok(())
    }

    async fn execute(&self, ctx: NodeContext<'_>) -> Result<NodeResult, NodeError> {
        let writer = Writer::from_config(ctx.config).map_err(config_error)?;
        let default = Value::from(INPUT);
        let input = ctx.config.get("value").unwrap_or(&default);
        execute_items(
            ctx,
            writer.format,
            "writer",
            |scope| {
                let value = match input.as_str() {
                    Some(INPUT) => scope.json,
                    Some("{{ $json.parsed }}") => scope
                        .json
                        .get("parsed")
                        .ok_or("input has no parsed field; map the Value field")?,
                    Some(template) if is_template(template) => {
                        return render(template, scope)
                            .map_err(|_| "could not evaluate Value expression".into());
                    }
                    _ => input,
                };
                InputBudget::default().check(value, 0)?;
                Ok(value.clone())
            },
            move |value| {
                let text = writer.write(&value)?;
                sized_item(object([("text", Value::String(text))]))
            },
        )
        .await
    }
}

#[derive(Default)]
struct InputBudget {
    entries: usize,
    text_bytes: usize,
}

impl InputBudget {
    fn check(&mut self, value: &Value, depth: usize) -> ParseResult<()> {
        if depth > 2 * MAX_DEPTH + 4 {
            return Err("document value is nested too deeply".into());
        }
        self.entries += 1;
        if self.entries > MAX_ENTRIES * 10 {
            return Err("document value has too many entries".into());
        }
        match value {
            Value::String(text) => self.text(text)?,
            Value::Array(values) => {
                for value in values {
                    self.check(value, depth + 1)?;
                }
            }
            Value::Object(values) => {
                for (key, value) in values {
                    self.text(key)?;
                    self.check(value, depth + 1)?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn text(&mut self, text: &str) -> ParseResult<()> {
        self.text_bytes += text.len();
        if self.text_bytes > MAX_OUTPUT_BYTES {
            return Err("document value text exceeds 16 MiB".into());
        }
        Ok(())
    }
}

/// Stops serialization before allocating more than the per-document text limit.
#[derive(Default)]
struct Output(Vec<u8>);

impl Output {
    fn push(&mut self, text: &str) -> ParseResult<()> {
        io::Write::write_all(self, text.as_bytes()).map_err(|_| SIZE_ERROR.into())
    }

    fn json(&mut self, value: &impl serde::Serialize) -> ParseResult<()> {
        serde_json::to_writer(self, value).map_err(|_| SIZE_ERROR.into())
    }

    fn finish(self) -> ParseResult<String> {
        String::from_utf8(self.0).map_err(|_| "generated document is not UTF-8".into())
    }
}

impl io::Write for Output {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > MAX_TEXT_BYTES - self.0.len() {
            return Err(io::Error::other(SIZE_ERROR));
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl fmt::Write for Output {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        io::Write::write_all(self, text.as_bytes()).map_err(|_| fmt::Error)
    }
}

fn array<'a>(value: &'a Value, field: &str) -> ParseResult<&'a [Value]> {
    value[field]
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| SHAPE_ERROR.into())
}

fn string<'a>(value: &'a Value, field: &str) -> ParseResult<&'a str> {
    value[field].as_str().ok_or_else(|| SHAPE_ERROR.into())
}
