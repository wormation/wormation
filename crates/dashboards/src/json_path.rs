use crate::{Error, Result};

pub const MAX_JSON_PATH_DEPTH: usize = 8;
pub const MAX_JSON_PATH_LEN: usize = 256;
const MAX_KEY_LEN: usize = 64;
const MAX_INDEX: usize = 10_000;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum JsonSegment {
    Key(String),
    Index(usize),
}

/// Parse a structured JSON extraction path into validated key/index segments.
///
/// Accepts:
/// - Dot/bracket paths: `customer.name`, `items[0].price`, `$.customer.name`
/// - PostgreSQL arrow shorthand: `->'customer'->>'name'`, `'name'`, `->0->>'title'`
/// - PostgreSQL brace path: `{customer,name}`
///
/// Output is always compiled with bound parameters — never interpolated raw into SQL.
pub fn parse_json_path(raw: &str) -> Result<Vec<JsonSegment>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(Error::Invalid("enter a JSON path or key".into()));
    }
    if trimmed.len() > MAX_JSON_PATH_LEN || trimmed.contains('\0') {
        return Err(Error::Invalid(format!(
            "JSON path allows at most {MAX_JSON_PATH_LEN} characters without NUL bytes"
        )));
    }

    let segments = if trimmed.starts_with('{') && trimmed.ends_with('}') {
        parse_brace_path(&trimmed[1..trimmed.len() - 1])?
    } else if trimmed.contains("->") {
        parse_arrow_path(trimmed)?
    } else {
        parse_dot_path(
            trimmed
                .strip_prefix("$.")
                .or_else(|| trimmed.strip_prefix('$'))
                .unwrap_or(trimmed),
        )?
    };

    if segments.is_empty() {
        return Err(Error::Invalid("enter a JSON path or key".into()));
    }
    if segments.len() > MAX_JSON_PATH_DEPTH {
        return Err(Error::Limit(format!(
            "JSON path allows at most {MAX_JSON_PATH_DEPTH} levels"
        )));
    }
    for seg in &segments {
        match seg {
            JsonSegment::Key(key) => {
                if key.is_empty() || key.len() > MAX_KEY_LEN || key.chars().any(char::is_control) {
                    return Err(Error::Invalid(format!(
                        "JSON key must be 1 to {MAX_KEY_LEN} printable characters"
                    )));
                }
            }
            JsonSegment::Index(idx) if *idx > MAX_INDEX => {
                return Err(Error::Limit(format!(
                    "JSON array index must be between 0 and {MAX_INDEX}"
                )));
            }
            _ => {}
        }
    }
    Ok(segments)
}

fn unquote_single(token: &str) -> &str {
    let t = token.trim();
    t.strip_prefix('\'')
        .and_then(|s| s.strip_suffix('\''))
        .or_else(|| t.strip_prefix('"').and_then(|s| s.strip_suffix('"')))
        .unwrap_or(t)
}

fn parse_brace_path(inner: &str) -> Result<Vec<JsonSegment>> {
    let mut out = Vec::new();
    for part in inner.split(',') {
        let p = unquote_single(part);
        if p.is_empty() {
            return Err(Error::Invalid("empty segment in JSON path".into()));
        }
        if let Ok(idx) = p.parse::<usize>() {
            out.push(JsonSegment::Index(idx));
        } else {
            out.push(JsonSegment::Key(p.to_owned()));
        }
    }
    Ok(out)
}

fn parse_arrow_path(input: &str) -> Result<Vec<JsonSegment>> {
    let mut out = Vec::new();
    // Split on `->>` or `->` while preserving quoted tokens simply.
    let normalized = input.replace("->>", "->");
    let parts: Vec<&str> = normalized.split("->").collect();
    for (i, part) in parts.iter().enumerate() {
        let p = part.trim();
        if p.is_empty() {
            if i == 0 {
                // Allow leading `->'key'` or `->>'key'`.
                continue;
            }
            return Err(Error::Invalid("empty segment after -> operator".into()));
        }
        let unquoted = unquote_single(p);
        let was_quoted = p.len() != unquoted.len();
        if !was_quoted && let Ok(idx) = unquoted.parse::<usize>() {
            out.push(JsonSegment::Index(idx));
        } else {
            out.push(JsonSegment::Key(unquoted.to_owned()));
        }
    }
    Ok(out)
}

fn parse_dot_path(input: &str) -> Result<Vec<JsonSegment>> {
    let mut out = Vec::new();
    let mut chars = input.chars().peekable();
    let mut current = String::new();

    while let Some(ch) = chars.next() {
        match ch {
            '.' => {
                if !current.is_empty() {
                    out.push(JsonSegment::Key(std::mem::take(&mut current)));
                }
            }
            '[' => {
                if !current.is_empty() {
                    out.push(JsonSegment::Key(std::mem::take(&mut current)));
                }
                let mut bracket = String::new();
                let mut closed = false;
                for inner in chars.by_ref() {
                    if inner == ']' {
                        closed = true;
                        break;
                    }
                    bracket.push(inner);
                }
                if !closed {
                    return Err(Error::Invalid("unclosed '[' in JSON path".into()));
                }
                let b = bracket.trim();
                let unquoted = unquote_single(b);
                if unquoted.is_empty() {
                    return Err(Error::Invalid("empty bracket segment in JSON path".into()));
                }
                if b.len() == unquoted.len()
                    && let Ok(idx) = unquoted.parse::<usize>()
                {
                    out.push(JsonSegment::Index(idx));
                } else {
                    out.push(JsonSegment::Key(unquoted.to_owned()));
                }
            }
            other => current.push(other),
        }
    }
    if !current.is_empty() {
        out.push(JsonSegment::Key(current));
    }
    Ok(out)
}

/// Text array bound to PostgreSQL's `#>> $1::text[]` operator.
pub fn to_pg_text_array(segments: &[JsonSegment]) -> Vec<String> {
    segments
        .iter()
        .map(|s| match s {
            JsonSegment::Key(k) => k.clone(),
            JsonSegment::Index(i) => i.to_string(),
        })
        .collect()
}

/// Standard SQL/JSON path bound to MySQL/MariaDB `JSON_EXTRACT` and SQL Server `JSON_VALUE`.
pub fn to_sql_json_path(segments: &[JsonSegment]) -> String {
    let mut out = String::from("$");
    for seg in segments {
        match seg {
            JsonSegment::Index(i) => out.push_str(&format!("[{i}]")),
            JsonSegment::Key(k) => {
                let simple = k.bytes().enumerate().all(|(i, b)| {
                    b.is_ascii_alphabetic() || b == b'_' || (i > 0 && b.is_ascii_digit())
                });
                if simple {
                    out.push('.');
                    out.push_str(k);
                } else {
                    let escaped = k.replace('\\', "\\\\").replace('"', "\\\"");
                    out.push_str(&format!(".\"{escaped}\""));
                }
            }
        }
    }
    out
}

/// Display label mirroring PostgreSQL's `->>` operator notation.
pub fn display_label(column_name: &str, segments: &[JsonSegment]) -> String {
    let path = segments
        .iter()
        .map(|s| match s {
            JsonSegment::Key(k) => k.clone(),
            JsonSegment::Index(i) => format!("[{i}]"),
        })
        .collect::<Vec<_>>()
        .join(".");
    format!("{column_name} ->> '{path}'")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_dot_bracket_arrow_and_brace_paths() {
        let dot = parse_json_path("customer.items[0].price").unwrap();
        assert_eq!(
            dot,
            vec![
                JsonSegment::Key("customer".into()),
                JsonSegment::Key("items".into()),
                JsonSegment::Index(0),
                JsonSegment::Key("price".into()),
            ]
        );
        assert_eq!(
            to_pg_text_array(&dot),
            vec!["customer", "items", "0", "price"]
        );
        assert_eq!(to_sql_json_path(&dot), "$.customer.items[0].price");

        assert_eq!(
            parse_json_path("->'customer'->'items'->0->>'price'").unwrap(),
            dot
        );
        assert_eq!(parse_json_path("{customer,items,0,price}").unwrap(), dot);
        assert_eq!(parse_json_path("$.customer.items[0].price").unwrap(), dot);
        assert_eq!(
            parse_json_path("user-meta.name").unwrap(),
            vec![
                JsonSegment::Key("user-meta".into()),
                JsonSegment::Key("name".into()),
            ]
        );
        assert_eq!(
            to_sql_json_path(&parse_json_path("user-meta.name").unwrap()),
            "$.\"user-meta\".name"
        );
    }

    #[test]
    fn rejects_invalid_or_deep_paths() {
        assert!(parse_json_path("").is_err());
        assert!(parse_json_path("a[0").is_err());
        assert!(parse_json_path("a.b.c.d.e.f.g.h.i").is_err());
        assert!(parse_json_path("a\0b").is_err());
        assert!(parse_json_path("items[99999]").is_err());
    }
}
