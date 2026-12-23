//! Writes and reads SOAP envelopes. Messages use the XML Values shape of Parse Document.
use serde_json::{Map, Value, json};
use wormation_nodes::{xml_text, xml_values};
use zeroize::Zeroizing;

const V11: &str = "http://schemas.xmlsoap.org/soap/envelope/";
const V12: &str = "http://www.w3.org/2003/05/soap-envelope";
const SECURITY: &str =
    "http://docs.oasis-open.org/wss/2004/01/oasis-200401-wss-wssecurity-secext-1.0.xsd";
const PASSWORD_TEXT: &str = "http://docs.oasis-open.org/wss/2004/01/oasis-200401-wss-username-token-profile-1.0#PasswordText";

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Version {
    V11,
    V12,
}

impl Version {
    fn namespace(self) -> &'static str {
        match self {
            Self::V11 => V11,
            Self::V12 => V12,
        }
    }
}

/// A complete `soap:Body` element that is known to be well-formed.
pub(super) struct Fragment(String);

/// Checks `content` inside one element, so that it cannot close the element and add siblings.
fn wrap(version: Version, name: &str, content: &str) -> Result<(String, Value), String> {
    let namespace = version.namespace();
    let text = format!("<soap:{name} xmlns:soap=\"{namespace}\">{content}</soap:{name}>");
    let mut parsed = xml_values(&text).map_err(|error| {
        format!(
            "the {} is not valid XML: {error}. Use escapeHtml() for inserted text",
            name.to_ascii_lowercase()
        )
    })?;
    let value = parsed[format!("soap:{name}")].take();
    Ok((text, value))
}

impl Fragment {
    pub fn xml(version: Version, content: &str) -> Result<Self, String> {
        let content = content.trim();
        let (text, value) = wrap(version, "Body", content)?;
        let whole = value.as_object().is_some_and(|fields| {
            fields
                .iter()
                .any(|(key, value)| value.is_object() && local(key) == "Envelope")
        });
        if whole {
            return Err("enter only the content of soap:Body. The node adds the envelope".into());
        }
        Ok(Self(text))
    }

    pub fn values(version: Version, value: Value) -> Result<Self, String> {
        let Value::Object(mut fields) = value else {
            return Err("the body must be a JSON object".into());
        };
        fields.values_mut().for_each(text_values);
        let attributes = fields
            .entry("@attributes")
            .or_insert_with(|| json!({}))
            .as_object_mut()
            .ok_or("`@attributes` must be an object")?;
        attributes.insert("xmlns:soap".into(), json!(version.namespace()));
        let text = xml_text(&json!({"soap:Body": fields}))
            .map_err(|error| format!("the body cannot be written as XML: {error}"))?;
        Ok(Self(text))
    }
}

/// XML has only text, so numbers and booleans are written as text and null as an empty element.
fn text_values(value: &mut Value) {
    match value {
        Value::Null => *value = json!(""),
        Value::Bool(_) | Value::Number(_) => *value = json!(value.to_string()),
        Value::Array(values) => values.iter_mut().for_each(text_values),
        Value::Object(fields) => fields.values_mut().for_each(text_values),
        Value::String(_) => {}
    }
}

pub(super) fn escape(text: &str) -> Result<Zeroizing<String>, String> {
    let mut out = Zeroizing::new(String::with_capacity(text.len() * 5));
    for char in text.chars() {
        match char {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            // Parsers turn a literal carriage return into a line feed.
            '\r' => out.push_str("&#13;"),
            '\t' | '\n' => out.push(char),
            char if char.is_control() && char.is_ascii() => {
                return Err("the WS-Security credential contains a control character".into());
            }
            char => out.push(char),
        }
    }
    Ok(out)
}

pub(super) fn write(
    version: Version,
    header: &str,
    token: Option<(&str, &str)>,
    body: Fragment,
) -> Result<String, String> {
    let header = header.trim();
    if !header.is_empty() {
        wrap(version, "Header", header)?;
    }
    let namespace = version.namespace();
    let mut text = format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?><soap:Envelope xmlns:soap=\"{namespace}\">"
    );
    if token.is_some() || !header.is_empty() {
        text.push_str("<soap:Header>");
        if let Some((username, password)) = token {
            let understand = if version == Version::V11 { "1" } else { "true" };
            text.push_str(&format!(
                "<wsse:Security xmlns:wsse=\"{SECURITY}\" soap:mustUnderstand=\"{understand}\">\
                 <wsse:UsernameToken><wsse:Username>{}</wsse:Username>\
                 <wsse:Password Type=\"{PASSWORD_TEXT}\">{}</wsse:Password>\
                 </wsse:UsernameToken></wsse:Security>",
                escape(username)?.as_str(),
                escape(password)?.as_str(),
            ));
        }
        text.push_str(header);
        text.push_str("</soap:Header>");
    }
    text.push_str(&body.0);
    text.push_str("</soap:Envelope>");
    Ok(text)
}

pub(super) struct Reply {
    pub body: Value,
    pub header: Value,
    pub fault: Option<String>,
}

impl Default for Reply {
    fn default() -> Self {
        Self {
            body: json!({}),
            header: json!({}),
            fault: None,
        }
    }
}

fn local(name: &str) -> &str {
    name.rsplit_once(':').map_or(name, |(_, local)| local)
}

fn declaration<'a>(value: &'a Value, name: &str) -> Option<&'a str> {
    value[name]
        .as_str()
        .or_else(|| value["@attributes"][name].as_str())
}

/// The namespace of the element `name`, declared on it or, innermost first, on its ancestors.
fn namespace<'a>(name: &str, value: &'a Value, ancestors: &[&'a Value]) -> Option<&'a str> {
    let key = match name.rsplit_once(':') {
        Some((prefix, _)) => format!("xmlns:{prefix}"),
        None => "xmlns".into(),
    };
    std::iter::once(value)
        .chain(ancestors.iter().copied())
        .find_map(|element| declaration(element, &key))
}

fn is_soap(name: &str, expected: &str, value: &Value, ancestors: &[&Value]) -> bool {
    local(name) == expected && matches!(namespace(name, value, ancestors), Some(V11 | V12))
}

fn child<'a>(parent: &'a Value, name: &str, ancestors: &[&Value]) -> Option<&'a Value> {
    let chain: Vec<_> = std::iter::once(parent)
        .chain(ancestors.iter().copied())
        .collect();
    parent
        .as_object()?
        .iter()
        .find(|(key, value)| is_soap(key, name, value, &chain))
        .map(|(_, value)| value)
}

pub(super) fn read(text: &str) -> Result<Reply, String> {
    let parsed = xml_values(text)?;
    let (name, envelope) = parsed
        .as_object()
        .and_then(|fields| fields.iter().next())
        .ok_or("it is empty")?;
    if !is_soap(name, "Envelope", envelope, &[]) {
        return Err(format!(
            "its root element is `{}`",
            name.chars().take(100).collect::<String>()
        ));
    }
    let body = child(envelope, "Body", &[]).ok_or("it has no soap:Body")?;
    let fault = child(body, "Fault", &[envelope]).map(describe_fault);
    let header = child(envelope, "Header", &[]).unwrap_or(&Value::Null);
    Ok(Reply {
        body: content(body, envelope),
        header: content(header, envelope),
        fault,
    })
}

/// The children of `soap:Body` or `soap:Header`. Namespace prefixes that they use, but that the
/// envelope declares, are declared again on each child, so that it can be used on its own.
fn content(element: &Value, envelope: &Value) -> Value {
    let fields = match element {
        Value::Object(fields) => fields,
        Value::String(text) if !text.trim().is_empty() => return json!({"#text": text}),
        _ => return json!({}),
    };
    let mut inherited = Map::new();
    for ancestor in [envelope, element] {
        let nested = ancestor["@attributes"].as_object();
        for (key, value) in nested
            .into_iter()
            .chain(ancestor.as_object())
            .flat_map(|fields| fields.iter())
        {
            if (key == "xmlns" || key.starts_with("xmlns:")) && value.is_string() {
                inherited.insert(key.clone(), value.clone());
            }
        }
    }
    let mut output = Map::new();
    for (key, value) in fields {
        if key == "xmlns" || key.starts_with("xmlns:") {
            continue;
        }
        let mut value = value.clone();
        for child in match &mut value {
            Value::Array(values) => values.iter_mut().collect::<Vec<_>>(),
            value => vec![value],
        } {
            declare(key, child, &inherited);
        }
        output.insert(key.clone(), value);
    }
    if let Some(Value::Object(attributes)) = output.get_mut("@attributes") {
        attributes.retain(|key, _| key != "xmlns" && !key.starts_with("xmlns:"));
        if attributes.is_empty() {
            output.remove("@attributes");
        }
    }
    Value::Object(output)
}

fn declare(name: &str, value: &mut Value, inherited: &Map<String, Value>) {
    let missing: Vec<_> = inherited
        .iter()
        .filter(|(key, _)| declaration(value, key).is_none())
        .filter(|(key, _)| match key.strip_prefix("xmlns:") {
            Some(prefix) => {
                let prefix = format!("{prefix}:");
                name.starts_with(&prefix) || uses(value, &prefix)
            }
            None => !name.contains(':') || has_plain_name(value),
        })
        .map(|(key, uri)| (key.clone(), uri.clone()))
        .collect();
    // An element with only text stays text, so that its shape does not depend on the declarations.
    if let Value::Object(fields) = value {
        for (key, uri) in missing {
            fields.entry(key).or_insert(uri);
        }
    }
}

/// Whether a name or a value such as `xsd:string` uses the prefix.
fn uses(value: &Value, prefix: &str) -> bool {
    match value {
        Value::String(text) => text.starts_with(prefix),
        Value::Array(values) => values.iter().any(|value| uses(value, prefix)),
        Value::Object(fields) => fields
            .iter()
            .any(|(key, value)| key.starts_with(prefix) || uses(value, prefix)),
        _ => false,
    }
}

fn has_plain_name(value: &Value) -> bool {
    match value {
        Value::Array(values) => values.iter().any(has_plain_name),
        Value::Object(fields) => fields.iter().any(|(key, value)| {
            !key.contains(':') && !key.starts_with(['#', '@']) && key != "xmlns"
                || has_plain_name(value)
        }),
        _ => false,
    }
}

fn describe_fault(fault: &Value) -> String {
    let find = |value: &Value, name: &str| -> Value {
        let found = value
            .as_object()
            .and_then(|fields| fields.iter().find(|(key, _)| local(key) == name));
        match found {
            // Several languages: use the first.
            Some((_, Value::Array(values))) => values.first().cloned().unwrap_or_default(),
            Some((_, value)) => value.clone(),
            None => Value::Null,
        }
    };
    let text = |value: Value| {
        let text = value.as_str().or(value["#text"].as_str());
        text.unwrap_or_default().trim().to_owned()
    };
    let mut code = text(find(fault, "faultcode"));
    let mut reason = text(find(fault, "faultstring"));
    if code.is_empty() && reason.is_empty() {
        let outer = find(fault, "Code");
        code = text(find(&outer, "Value"));
        let inner = text(find(&find(&outer, "Subcode"), "Value"));
        if !inner.is_empty() {
            code = format!("{code} ({inner})");
        }
        reason = text(find(&find(fault, "Reason"), "Text"));
    }
    match (code.is_empty(), reason.is_empty()) {
        (true, true) => "without a code or reason".into(),
        (false, true) => code,
        (true, false) => format!("without a code: {reason}"),
        (false, false) => format!("{code}: {reason}"),
    }
}
