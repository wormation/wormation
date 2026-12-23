//! RFC 4515 filters with named values. A value goes into the request as its own bytes and never
//! passes through the filter text, so it cannot change what the filter matches.
use std::collections::{BTreeMap, BTreeSet};

use super::ber::{BOOLEAN, OCTETS, SEQUENCE, sequence, tlv};

const MAX_DEPTH: usize = 32;
const MAX_LENGTH: usize = 64 * 1024;

pub(super) struct Filter<'a> {
    text: &'a str,
    at: usize,
    values: Option<&'a BTreeMap<String, String>>,
    used: BTreeSet<String>,
}

#[derive(Debug)]
enum Piece {
    Bytes(Vec<u8>),
    Any,
}

/// Without `values`, checks the syntax only. Returns the encoded filter and the names it uses.
pub(super) fn compile(
    text: &str,
    values: Option<&BTreeMap<String, String>>,
) -> Result<(Vec<u8>, BTreeSet<String>), String> {
    if text.len() > MAX_LENGTH {
        return Err("the filter exceeds 64 KiB".into());
    }
    if wormation_expr::is_template(text) {
        return Err("write `:name` in the filter and set the name under Filter values".into());
    }
    let text = text.trim();
    let mut filter = Filter {
        text,
        at: 0,
        values,
        used: BTreeSet::new(),
    };
    let encoded = filter.group(0)?;
    if filter.at != text.len() {
        return Err(filter.error("unexpected text after the filter"));
    }
    Ok((encoded, filter.used))
}

impl Filter<'_> {
    fn error(&self, message: &str) -> String {
        let column = self.text[..self.at].chars().count() + 1;
        format!("filter, character {column}: {message}")
    }

    fn peek(&self) -> Option<char> {
        self.text[self.at..].chars().next()
    }

    fn take(&mut self, expected: char) -> Result<(), String> {
        if self.peek() == Some(expected) {
            self.at += expected.len_utf8();
            Ok(())
        } else {
            Err(self.error(&format!("expected `{expected}`")))
        }
    }

    fn space(&mut self) {
        while self.peek().is_some_and(char::is_whitespace) {
            self.at += 1;
        }
    }

    fn group(&mut self, depth: usize) -> Result<Vec<u8>, String> {
        if depth > MAX_DEPTH {
            return Err(self.error("use at most 32 nested groups"));
        }
        self.take('(')?;
        self.space();
        let encoded = match self.peek() {
            Some(operator @ ('&' | '|')) => {
                self.at += 1;
                self.space();
                let mut parts = Vec::new();
                while self.peek() == Some('(') {
                    parts.push(self.group(depth + 1)?);
                    self.space();
                }
                if parts.is_empty() {
                    return Err(self.error("add a condition"));
                }
                sequence(if operator == '&' { 0xa0 } else { 0xa1 }, &parts)
            }
            Some('!') => {
                self.at += 1;
                self.space();
                let inner = self.group(depth + 1)?;
                self.space();
                tlv(0xa2, &inner)
            }
            _ => self.condition()?,
        };
        self.take(')')?;
        Ok(encoded)
    }

    fn condition(&mut self) -> Result<Vec<u8>, String> {
        let rest = &self.text[self.at..];
        let end = rest
            .find(['=', '(', ')'])
            .filter(|end| rest[*end..].starts_with('='))
            .ok_or_else(|| self.error("expected a condition such as `mail=:mail`"))?;
        let (name, tag) = match rest[..end].chars().next_back() {
            Some('>') => (&rest[..end - 1], 0xa5),
            Some('<') => (&rest[..end - 1], 0xa6),
            Some('~') => (&rest[..end - 1], 0xa8),
            Some(':') => (&rest[..end - 1], 0xa9),
            _ => (&rest[..end], 0xa3),
        };
        let name = name.trim();
        if tag == 0xa9 {
            let (attribute, rule, dn) = self.extended(name)?;
            self.at += end + 1;
            let value = self.single()?;
            let mut parts = Vec::new();
            if let Some(rule) = rule {
                parts.push(tlv(0x81, rule.as_bytes()));
            }
            if !attribute.is_empty() {
                parts.push(tlv(0x82, attribute.as_bytes()));
            }
            parts.push(tlv(0x83, &value));
            if dn {
                parts.push(tlv(0x84, &[0xff]));
            }
            return Ok(sequence(tag, &parts));
        }
        if !is_attribute(name) {
            return Err(self.error("enter a valid attribute name"));
        }
        let attribute = tlv(OCTETS, name.as_bytes());
        self.at += end + 1;
        if tag != 0xa3 {
            let value = self.single()?;
            return Ok(sequence(tag, &[attribute, tlv(OCTETS, &value)]));
        }
        let pieces = self.pieces()?;
        match &pieces[..] {
            [Piece::Any] => return Ok(tlv(0x87, name.as_bytes())),
            [] => return Ok(sequence(tag, &[attribute, tlv(OCTETS, &[])])),
            [Piece::Bytes(value)] => {
                return Ok(sequence(tag, &[attribute, tlv(OCTETS, value)]));
            }
            _ => {}
        }
        let last = pieces.len() - 1;
        let parts: Vec<_> = pieces
            .iter()
            .enumerate()
            .filter_map(|(index, piece)| match piece {
                Piece::Any => None,
                Piece::Bytes(value) if index == 0 => Some(tlv(0x80, value)),
                Piece::Bytes(value) if index == last => Some(tlv(0x82, value)),
                Piece::Bytes(value) => Some(tlv(0x81, value)),
            })
            .collect();
        Ok(sequence(0xa4, &[attribute, sequence(SEQUENCE, &parts)]))
    }

    /// `attribute:dn:rule`, where either the attribute or the rule may be missing.
    fn extended<'n>(&self, name: &'n str) -> Result<(&'n str, Option<&'n str>, bool), String> {
        let mut parts = name.split(':');
        let attribute = parts.next().unwrap_or_default();
        let mut rest: Vec<_> = parts.collect();
        let dn = rest
            .first()
            .is_some_and(|part| part.eq_ignore_ascii_case("dn"));
        if dn {
            rest.remove(0);
        }
        let valid = match rest[..] {
            [] => is_attribute(attribute),
            [rule] => (attribute.is_empty() || is_attribute(attribute)) && is_attribute(rule),
            _ => false,
        };
        if !valid {
            return Err(self.error("enter a valid attribute or matching rule"));
        }
        Ok((attribute, rest.first().copied(), dn))
    }

    fn single(&mut self) -> Result<Vec<u8>, String> {
        let mut pieces = self.pieces()?;
        match pieces.pop() {
            None => Ok(Vec::new()),
            Some(Piece::Bytes(value)) if pieces.is_empty() => Ok(value),
            _ => Err(self.error("`*` works only with `=`; write `\\2a` for a literal asterisk")),
        }
    }

    fn pieces(&mut self) -> Result<Vec<Piece>, String> {
        let mut pieces: Vec<Piece> = Vec::new();
        loop {
            let bytes = match self.peek() {
                None | Some(')') => return Ok(pieces),
                Some('(') => return Err(self.error("write `\\28` for a literal parenthesis")),
                Some('*') => {
                    self.at += 1;
                    if matches!(pieces.last(), Some(Piece::Any)) {
                        return Err(self.error("remove the repeated `*`"));
                    }
                    pieces.push(Piece::Any);
                    continue;
                }
                Some('\\') => {
                    let digits = self.text.get(self.at + 1..self.at + 3);
                    let byte = digits
                        .filter(|digits| digits.bytes().all(|b| b.is_ascii_hexdigit()))
                        .and_then(|digits| u8::from_str_radix(digits, 16).ok())
                        .ok_or_else(|| self.error("write two hexadecimal digits after `\\`"))?;
                    self.at += 3;
                    vec![byte]
                }
                Some(':') if self.name().is_some() => {
                    let name = self.name().unwrap_or_default().to_owned();
                    self.at += 1 + name.len();
                    let value = match self.values {
                        None => vec![b'x'],
                        Some(values) => values
                            .get(&name)
                            .ok_or_else(|| missing(&name))?
                            .clone()
                            .into_bytes(),
                    };
                    self.used.insert(name);
                    value
                }
                Some(char) => {
                    self.at += char.len_utf8();
                    char.to_string().into_bytes()
                }
            };
            match pieces.last_mut() {
                Some(Piece::Bytes(last)) => last.extend(bytes),
                _ => pieces.push(Piece::Bytes(bytes)),
            }
        }
    }

    /// The name after the `:` at the current position.
    fn name(&self) -> Option<&str> {
        let rest = &self.text[self.at + 1..];
        let end = rest
            .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .unwrap_or(rest.len());
        Some(&rest[..end]).filter(|name| is_name(name))
    }
}

pub(super) fn missing(name: &str) -> String {
    format!("set `{name}` under Filter values, or write `\\3a` for a literal colon")
}

pub(super) fn is_name(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// A name or numeric object identifier, optionally with options such as `;binary`.
pub(super) fn is_attribute(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b';' | b'_'))
}

// `typesOnly` of the search request is the only other boolean.
pub(super) fn no() -> Vec<u8> {
    tlv(BOOLEAN, &[0])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode(text: &str, values: &[(&str, &str)]) -> Result<Vec<u8>, String> {
        let values = values
            .iter()
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect();
        compile(text, Some(&values)).map(|(encoded, _)| encoded)
    }

    #[test]
    fn values_match_only_literally() {
        for (value, escaped) in [
            ("*", "\\2a"),
            ("a)(uid=*", "a\\29\\28uid=\\2a"),
            ("\\2a", "\\5c2a"),
            ("\0", "\\00"),
            ("Zoë :x", "Zo\\c3\\ab \\3ax"),
        ] {
            for template in ["(cn=?)", "(cn=?*)", "(cn=*?)", "(cn>=?)", "(cn:=?)"] {
                assert_eq!(
                    encode(&template.replace('?', ":value"), &[("value", value)]).unwrap(),
                    encode(&template.replace('?', escaped), &[]).unwrap(),
                    "{template} {value:?}"
                );
            }
        }
        // A single equality match, not a presence test.
        assert_eq!(
            encode("(cn=:a)", &[("a", "*")]).unwrap(),
            b"\xa3\x07\x04\x02cn\x04\x01*"
        );
        assert_eq!(encode("(cn=*)", &[]).unwrap(), b"\x87\x02cn");
    }

    #[test]
    fn standard_filters() {
        assert_eq!(
            encode("( &(a=1) (!(b=2)) )", &[]).unwrap(),
            b"\xa0\x12\xa3\x06\x04\x01a\x04\x011\xa2\x08\xa3\x06\x04\x01b\x04\x012"
        );
        assert_eq!(
            encode("(a=x*y*z)", &[]).unwrap(),
            b"\xa4\x0e\x04\x01a\x30\x09\x80\x01x\x81\x01y\x82\x01z"
        );
        assert_eq!(
            encode("(memberOf:1.2.840.113556.1.4.1941:=:g)", &[("g", "x")]).unwrap(),
            b"\xa9\x26\x81\x171.2.840.113556.1.4.1941\x82\x08memberOf\x83\x01x"
        );
        assert_eq!(
            encode("(o:dn:=x)", &[]).unwrap(),
            b"\xa9\x09\x82\x01o\x83\x01x\x84\x01\xff"
        );
        for text in [
            "(a=)",
            "(|(a=1))",
            "(a~=1)",
            "(a<=1)",
            "(t=12:30)",
            "(cn;lang-de=x)",
        ] {
            assert!(encode(text, &[]).is_ok(), "{text}");
        }
    }

    #[test]
    fn invalid_filters_name_the_position() {
        for text in [
            "",
            "a=1",
            "(a=1",
            "(a=1))",
            "(&)",
            "(a)",
            "(=1)",
            "(a b=1)",
            "(a=(b))",
            "(a=**)",
            "(a>=x*)",
            "(a=\\2)",
            "(a=\\zz)",
            "(a=\\é)",
            "(a:b:c:=1)",
            "(!(a=1)(b=2))",
            "(a={{ $json.a }})",
        ] {
            assert!(encode(text, &[]).is_err(), "{text}");
        }
        assert!(encode("(a=1)x", &[]).unwrap_err().contains("character 6"));
        assert!(encode("(a=:b)", &[]).unwrap_err().contains("set `b`"));
        let deep = |depth| format!("{}(a=1){}", "(!".repeat(depth), ")".repeat(depth));
        assert!(encode(&deep(32), &[]).is_ok());
        assert!(encode(&deep(33), &[]).is_err());
    }

    #[test]
    fn names_are_reported() {
        let (_, names) = compile("(&(a=:one)(b=x:two*)(c=\\3athree))", None).unwrap();
        assert_eq!(names.into_iter().collect::<Vec<_>>(), ["one", "two"]);
    }
}
