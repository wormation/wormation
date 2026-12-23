mod css;
mod html;
mod icalendar;
mod json;
mod writer;
mod xml;
mod yaml;

#[cfg(test)]
mod tests;

use std::{
    io,
    sync::{Arc, LazyLock},
};

use async_trait::async_trait;
use serde_json::{Value, json};
use tokio::sync::Semaphore;
use wormation_expr::{is_template, render};

use super::descriptor;
use crate::{
    MAIN, Node, NodeContext, NodeDescriptor, NodeError, NodeResult, PortItems, Registry,
    util::schema,
};

pub(super) const MAX_TEXT_BYTES: usize = 1024 * 1024;
pub(super) use icalendar::ParseCalendar;
pub(super) use writer::write_json;
pub(super) const MAX_DEPTH: usize = 64;
pub(super) const MAX_ENTRIES: usize = 50_000;
pub(super) const MAX_OUTPUT_BYTES: usize = 16 * 1024 * 1024;
pub(super) const DEPTH_ERROR: &str = "document exceeds 64 levels of nesting";
pub(super) const ENTRY_ERROR: &str = "document exceeds 50,000 structural entries";

type ParseResult<T = Value> = Result<T, String>;
type ParseFn = fn(&str) -> ParseResult;

pub(super) fn parse_json(text: &str) -> ParseResult {
    check_text_size(text)?;
    json::parse(text)
}

pub(super) static PARSE_SLOTS: LazyLock<Semaphore> =
    LazyLock::new(|| Semaphore::new(std::thread::available_parallelism().map_or(1, usize::from)));

struct ParserNode {
    kind: &'static str,
    title: &'static str,
    format: Option<Format>,
    icon: &'static str,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Format {
    Json,
    Yaml,
    Xml,
    Html,
    Css,
}

impl Format {
    fn from_config(config: &Value, message: &'static str) -> Result<Self, &'static str> {
        match config.get("format").and_then(Value::as_str) {
            Some("json") => Ok(Self::Json),
            Some("yaml") => Ok(Self::Yaml),
            Some("xml") => Ok(Self::Xml),
            Some("html") => Ok(Self::Html),
            Some("css") => Ok(Self::Css),
            _ => Err(message),
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Json => "JSON",
            Self::Yaml => "YAML",
            Self::Xml => "XML",
            Self::Html => "HTML",
            Self::Css => "CSS",
        }
    }

    fn parser(self, config: &Value) -> Result<ParseFn, &'static str> {
        match self {
            Self::Json => Ok(json::parse),
            Self::Yaml => Ok(yaml::parse),
            Self::Xml if xml_tree(config, "outputFormat")? => Ok(xml::parse_tree),
            Self::Xml => Ok(xml::parse_values),
            Self::Html => Ok(html::parse),
            Self::Css => Ok(css::parse),
        }
    }
}

fn format_field(label: &str) -> Value {
    let options = [
        Format::Json,
        Format::Yaml,
        Format::Xml,
        Format::Html,
        Format::Css,
    ]
    .map(|format| json!({"value": format.label().to_ascii_lowercase(), "label": format.label()}));
    json!({"name": "format", "label": label, "type": "select", "options": options})
}

fn xml_shape_field(name: &str, label: &str) -> Value {
    schema::select(
        name,
        label,
        &[("values", "Values"), ("tree", "DOM tree")],
        "values",
    )
}

fn xml_tree(config: &Value, field: &str) -> Result<bool, &'static str> {
    match config.get(field).map_or(Some("values"), Value::as_str) {
        Some("values") => Ok(false),
        Some("tree") => Ok(true),
        _ => Err("choose Values or DOM tree for XML"),
    }
}

pub(super) fn register(registry: &mut Registry) {
    for (kind, title, format, icon) in [
        (
            "core.parseJson",
            "Parse JSON",
            Some(Format::Json),
            "file-json",
        ),
        (
            "core.parseYaml",
            "Parse YAML",
            Some(Format::Yaml),
            "list-tree",
        ),
        ("core.parseXml", "Parse XML", Some(Format::Xml), "code-xml"),
        (
            "core.parseHtml",
            "Parse HTML",
            Some(Format::Html),
            "file-code",
        ),
        (
            "core.parseCss",
            "Parse CSS",
            Some(Format::Css),
            "paintbrush",
        ),
        ("core.parseDocument", "Format Parser", None, "file-input"),
    ] {
        registry.register(Arc::new(ParserNode {
            kind,
            title,
            format,
            icon,
        }));
    }
    registry.register(Arc::new(writer::WriteDocument));
}

#[async_trait]
impl Node for ParserNode {
    fn descriptor(&self) -> NodeDescriptor {
        let legacy = self.format.is_some();
        let mut fields = vec![schema::with(
            schema::field("text", "Text", "text"),
            "expression",
            Value::Bool(true),
        )];
        let xml_field = || xml_shape_field("outputFormat", "Output format");
        let description = match self.format {
            Some(format) => {
                if format == Format::Xml {
                    fields.push(xml_field());
                }
                format!("Parse {} text into the parsed field.", format.label())
            }
            None => {
                fields.insert(0, format_field("Source format"));
                fields.push(schema::show_if(xml_field(), "format", &["xml"]));
                fields.push(schema::select(
                    "targetFormat",
                    "Output",
                    &[
                        ("value", "Structured value"),
                        ("json", "JSON text"),
                        ("yaml", "YAML text"),
                        ("xml", "XML text"),
                        ("html", "HTML text"),
                        ("css", "CSS text"),
                    ],
                    "value",
                ));
                fields.push(schema::show_if(
                    xml_shape_field("targetXmlShape", "XML writer shape"),
                    "targetFormat",
                    &["xml"],
                ));
                "Parse or convert JSON, YAML, XML, HTML or CSS into a structured value or document text.".into()
            }
        };
        let mut schema = schema::form(fields);
        if legacy {
            schema["hiddenFromPicker"] = Value::Bool(true);
        }
        let mut node = descriptor(self.kind, self.title, "Data", "", self.icon, schema);
        node.description = description.into();
        node
    }

    fn check_config(&self, config: &Value) -> Result<(), String> {
        self.format(config)?.parser(config)?;
        if self.format.is_none() {
            writer::Writer::target(config)?;
        }
        Ok(())
    }

    async fn execute(&self, ctx: NodeContext<'_>) -> Result<NodeResult, NodeError> {
        let template = ctx
            .config
            .get("text")
            .and_then(Value::as_str)
            .ok_or_else(|| NodeError::Config("set the Text field to a string".into()))?;
        let format = self.format(ctx.config).map_err(config_error)?;
        let parse = format.parser(ctx.config).map_err(config_error)?;
        let legacy = self.format.is_some();
        let writer = if legacy {
            None
        } else {
            writer::Writer::target(ctx.config).map_err(config_error)?
        };
        execute_items(
            ctx,
            format,
            "parser",
            |scope| {
                let text = if is_template(template) {
                    match render(template, scope)
                        .map_err(|_| "could not evaluate Text expression")?
                    {
                        Value::String(text) => text,
                        _ => return Err("Text expression must resolve to a string".into()),
                    }
                } else {
                    check_text_size(template)?;
                    template.to_owned()
                };
                check_text_size(&text)?;
                Ok(text)
            },
            move |text: String| {
                let value = parse(text.strip_prefix('\u{feff}').unwrap_or(&text))?;
                let item = if legacy {
                    object([("parsed", value)])
                } else if let Some(writer) = writer {
                    writer.convert(&value)?
                } else {
                    value
                };
                sized_item(item)
            },
        )
        .await
    }
}

/// Parses XML into the Values shape with the limits of Parse Document, except for its text size.
pub fn xml_values(text: &str) -> Result<Value, String> {
    xml::parse_values(text)
}

/// Writes a value in the Values shape as XML of up to 1 MiB.
pub fn xml_text(value: &Value) -> Result<String, String> {
    writer::write_xml(value)
}

pub fn preview_document(config: &Value, text: &str) -> Result<Value, String> {
    check_text_size(text)?;
    let format = Format::from_config(config, "select a Source format")?;
    let parse = format.parser(config)?;
    let writer = writer::Writer::target(config)?;
    let data = parse(text.strip_prefix('\u{feff}').unwrap_or(text))
        .map_err(|error| format!("parse {}: {error}", format.label()))?;
    fn display(value: &Value) -> Result<Value, String> {
        let mut text = serde_json::to_string(value).map_err(|_| "cannot display document")?;
        let truncated = text.len() > 65536;
        if truncated {
            text.truncate(text.floor_char_boundary(65536));
        }
        Ok(json!({"text":text,"truncated":truncated}))
    }
    let mut result = json!({"data":display(&data)?});
    if let Some(writer) = writer {
        match writer.convert(&data) {
            Ok(item) => result["output"] = display(&item)?,
            Err(error) => result["error"] = Value::String(error),
        }
    }
    Ok(result)
}

impl ParserNode {
    fn format(&self, config: &Value) -> Result<Format, &'static str> {
        match self.format {
            Some(format) => Ok(format),
            None => Format::from_config(config, "select a Source format"),
        }
    }
}

fn config_error(message: &'static str) -> NodeError {
    NodeError::Config(message.into())
}

async fn execute_items<I: Send + 'static>(
    mut ctx: NodeContext<'_>,
    format: Format,
    operation: &str,
    prepare: impl Fn(&wormation_expr::Scope<'_>) -> ParseResult<I> + Send,
    process: impl Fn(I) -> ParseResult<(Value, usize)> + Copy + Send + 'static,
) -> Result<NodeResult, NodeError> {
    let items = ctx.take_main();
    let scope = ctx.scope();
    let mut output = Vec::new();
    let mut errors = Vec::new();
    let mut sources = ctx.output_sources();
    let mut output_bytes = 2; // Array brackets.
    for (index, item) in items.iter().enumerate() {
        let item_scope = scope.item(item, &items, index);
        let result = tokio::select! {
            biased;
            _ = ctx.cancellation.cancelled() => return Err(NodeError::Execution(format!("document {operation} cancelled"))),
            result = async {
                let permit = PARSE_SLOTS.acquire().await.expect("parse semaphore is never closed");
                let input = prepare(&item_scope)?;
                tokio::task::spawn_blocking(move || {
                    let _permit = permit;
                    process(input)
                })
                .await
                .map_err(|_| format!("document {operation} failed"))?
            } => result,
        };
        match result {
            Ok((result, bytes)) => {
                output_bytes += bytes + usize::from(!output.is_empty());
                if output_bytes > MAX_OUTPUT_BYTES {
                    return Err(NodeError::Execution(format!(
                        "{operation} output exceeds 16 MiB"
                    )));
                }
                output.push(result);
                sources.record(MAIN, (0, index), None);
            }
            Err(error) => ctx.item_error(
                &mut errors,
                index,
                item,
                format!("{}: {error}", format.label()),
            )?,
        }
    }
    ctx.record_sources(sources);
    Ok(NodeResult::with_errors(
        PortItems::from([(MAIN.into(), output)]),
        errors,
    ))
}

fn sized_item(item: Value) -> ParseResult<(Value, usize)> {
    let size = serialized_size(&item).map_err(|_| "could not encode document item")?;
    Ok((item, size))
}

pub(super) fn check_text_size(text: &str) -> ParseResult<()> {
    if text.len() > MAX_TEXT_BYTES {
        return Err("text exceeds 1 MiB".into());
    }
    Ok(())
}

#[derive(Default)]
struct SerializedSize(usize);

pub(super) fn serialized_size(value: &Value) -> Result<usize, serde_json::Error> {
    let mut size = SerializedSize::default();
    serde_json::to_writer(&mut size, value)?;
    Ok(size.0)
}

impl io::Write for SerializedSize {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0 += buf.len();
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn check_depth(depth: usize) -> Result<(), &'static str> {
    if depth > MAX_DEPTH {
        return Err(DEPTH_ERROR);
    }
    Ok(())
}

#[derive(Default)]
struct Entries(usize);

impl Entries {
    fn add(&mut self, count: usize) -> Result<(), &'static str> {
        self.0 += count;
        if self.0 > MAX_ENTRIES {
            return Err(ENTRY_ERROR);
        }
        Ok(())
    }
}

fn object<const N: usize>(fields: [(&str, Value); N]) -> Value {
    Value::Object(
        fields
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value))
            .collect(),
    )
}

// An inherited XML namespace or reconstructed HTML formatting element can
// repeat the same source string many times. Bound those copies before allocating.
#[derive(Default)]
struct MarkupBudget(usize);

impl MarkupBudget {
    fn charge(&mut self, bytes: usize) -> ParseResult<()> {
        self.0 += bytes;
        if self.0 > MAX_OUTPUT_BYTES {
            return Err("expanded markup text exceeds 16 MiB".into());
        }
        Ok(())
    }

    fn element(
        &mut self,
        name: &str,
        namespace: Option<&str>,
        attributes: Vec<Value>,
        children: Vec<Value>,
    ) -> ParseResult {
        self.charge(name.len() + namespace.map_or(0, str::len))?;
        Ok(object([
            ("type", "element".into()),
            ("name", name.into()),
            ("namespace", Value::from(namespace)),
            ("attributes", Value::Array(attributes)),
            ("children", Value::Array(children)),
        ]))
    }

    fn attribute(&mut self, name: &str, namespace: Option<&str>, value: &str) -> ParseResult {
        self.charge(name.len() + namespace.map_or(0, str::len) + value.len())?;
        Ok(json!({ "name": name, "namespace": namespace, "value": value }))
    }

    fn text(&mut self, text: &str) -> ParseResult {
        self.charge(text.len())?;
        Ok(json!({ "type": "text", "value": text }))
    }
}
