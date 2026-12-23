//! The `text/event-stream` format, with bounded memory for events of any size.
use std::time::Duration;

pub(super) const MAX_EVENT: usize = 256 * 1024;
const MAX_ID: usize = 4 * 1024;

#[derive(Debug, PartialEq)]
pub(super) struct Message {
    /// Only an ID that this event carries itself.
    pub id: Option<String>,
    pub event: String,
    pub data: String,
}

#[derive(Debug, PartialEq)]
pub(super) enum Item {
    Message(Message),
    /// The event was larger than `MAX_EVENT`.
    Skipped,
    /// The position to resume from. Empty if the server cleared it.
    Position(String),
}

#[derive(Default)]
pub(super) struct Parser {
    line: Vec<u8>,
    /// The last chunk ended with a carriage return, so a line feed belongs to it.
    after_return: bool,
    started: bool,
    oversized: bool,
    data: Option<String>,
    event: String,
    id: Option<String>,
    pub retry: Option<Duration>,
}

impl Parser {
    pub fn push(&mut self, mut bytes: &[u8]) -> Vec<Item> {
        let mut items = Vec::new();
        if std::mem::take(&mut self.after_return)
            && let Some(rest) = bytes.strip_prefix(b"\n")
        {
            bytes = rest;
        }
        while let Some(end) = bytes.iter().position(|byte| matches!(byte, b'\r' | b'\n')) {
            self.extend(&bytes[..end]);
            let ending = if bytes[end..].starts_with(b"\r\n") {
                2
            } else {
                1
            };
            self.after_return = bytes[end] == b'\r' && end + 1 == bytes.len();
            bytes = &bytes[end + ending..];
            self.line(&mut items);
        }
        self.extend(bytes);
        items
    }

    fn extend(&mut self, bytes: &[u8]) {
        if self.line.len() + bytes.len() > MAX_EVENT + 16 {
            // Keep the field name only. The event is skipped at its end.
            self.oversized = true;
            let room = 16_usize.saturating_sub(self.line.len());
            self.line.extend_from_slice(&bytes[..room.min(bytes.len())]);
            self.line.truncate(16);
        } else {
            self.line.extend_from_slice(bytes);
        }
    }

    fn line(&mut self, items: &mut Vec<Item>) {
        let line = std::mem::take(&mut self.line);
        let mut line = line.as_slice();
        if !std::mem::replace(&mut self.started, true) {
            line = line.strip_prefix(b"\xef\xbb\xbf").unwrap_or(line);
        }
        if line.is_empty() {
            return self.dispatch(items);
        }
        let (name, value) = match line.iter().position(|byte| *byte == b':') {
            Some(at) => {
                let value = &line[at + 1..];
                (&line[..at], value.strip_prefix(b" ").unwrap_or(value))
            }
            None => (line, &b""[..]),
        };
        match name {
            b"data" => {
                let size = self.data.as_ref().map_or(0, |data| data.len() + 1);
                if self.oversized || size + value.len() > MAX_EVENT {
                    self.oversized = true;
                    self.data = Some(String::new());
                    return;
                }
                let value = String::from_utf8_lossy(value);
                match &mut self.data {
                    Some(data) => {
                        data.push('\n');
                        data.push_str(&value);
                    }
                    None => self.data = Some(value.into_owned()),
                }
            }
            b"event" => self.event = String::from_utf8_lossy(value).into_owned(),
            // An ID that cannot be sent back in a header is ignored.
            b"id" if value.len() <= MAX_ID && !value.iter().any(u8::is_ascii_control) => {
                if let Ok(id) = std::str::from_utf8(value) {
                    self.id = Some(id.to_owned());
                }
            }
            b"retry" if !value.is_empty() && value.iter().all(u8::is_ascii_digit) => {
                self.retry = std::str::from_utf8(value)
                    .ok()
                    .and_then(|text| text.parse().ok())
                    .map(Duration::from_millis);
            }
            _ => {}
        }
    }

    fn dispatch(&mut self, items: &mut Vec<Item>) {
        let id = self.id.take();
        let event = std::mem::take(&mut self.event);
        let data = self.data.take();
        if std::mem::take(&mut self.oversized) {
            items.push(Item::Skipped);
        } else if let Some(data) = data.filter(|data| !data.is_empty()) {
            items.push(Item::Message(Message {
                id: id.clone().filter(|id| !id.is_empty()),
                event: if event.is_empty() {
                    "message".into()
                } else {
                    event
                },
                data,
            }));
        }
        // After the event, so that saving in between never skips it.
        if let Some(id) = id {
            items.push(Item::Position(id));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(id: Option<&str>, event: &str, data: &str) -> Item {
        Item::Message(Message {
            id: id.map(Into::into),
            event: event.into(),
            data: data.into(),
        })
    }

    #[test]
    fn parses_the_same_events_however_the_stream_is_split() {
        let text = "\u{feff}: comment\r\ndata: one\r\n\r\nevent: update\rdata:{\"a\":\"ü\"}\rdata: two\rid: 7\r\rid\ndata: three\n\n\
                    data\n\nevent: only\n\nid: 9\n\nretry: 2500\nretry: soon\nid: a\0b\ndata: four\n\ndata: unfinished\n";
        let expected = [
            message(None, "message", "one"),
            message(Some("7"), "update", "{\"a\":\"ü\"}\ntwo"),
            Item::Position("7".into()),
            message(None, "message", "three"),
            Item::Position(String::new()),
            Item::Position("9".into()),
            message(None, "message", "four"),
        ];
        for size in [1, 2, 3, 7, text.len()] {
            let mut parser = Parser::default();
            let items: Vec<_> = text
                .as_bytes()
                .chunks(size)
                .flat_map(|chunk| parser.push(chunk))
                .collect();
            assert_eq!(items, expected, "chunks of {size}");
            assert_eq!(parser.retry, Some(Duration::from_millis(2500)));
        }
    }

    #[test]
    fn oversized_events_use_bounded_memory_and_keep_their_position() {
        let mut parser = Parser::default();
        let mut items = parser.push(b"id: 1\ndata: ");
        for _ in 0..100 {
            items.extend(parser.push(&[b'x'; 64 * 1024]));
            assert!(parser.line.len() <= MAX_EVENT + 16);
        }
        items.extend(parser.push(b"\n\n"));
        for _ in 0..10 {
            items.extend(parser.push(format!("data: {}\n", "y".repeat(64 * 1024)).as_bytes()));
            assert!(parser.data.as_ref().unwrap().len() <= MAX_EVENT);
        }
        items.extend(parser.push(b"\ndata: small\n\n"));
        assert_eq!(
            items,
            [
                Item::Skipped,
                Item::Position("1".into()),
                Item::Skipped,
                message(None, "message", "small")
            ]
        );
    }
}
