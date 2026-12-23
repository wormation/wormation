//! Folder listings: `MLSD` facts, or the Unix and Windows styles of `LIST`.
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Value, json};

const MAX_ENTRIES: usize = 10_000;

// Type, permissions, links, owner and group, size, date and one separating space before the name.
static UNIX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^([bcdlps-])[-rwxsStTlL]{9}[.+@]?\s*\d+\s+(?:.*?\s)??(\d+)\s+(?:[^\s\d]{3,}\s+\d{1,2}|\d{1,2}\.?\s+[^\s\d]{3,}|\d{4}-\d{2}-\d{2})\s+(?:\d{1,2}:\d{2}|\d{4})\s(.+)$",
    )
    .expect("valid pattern")
});
static WINDOWS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\d{2}-\d{2}-\d{2,4}\s+\d{1,2}:\d{2}\s*(?:[AP]M)?\s+(<[A-Z]+>|[\d,.]+)\s+(\S.*)$")
        .expect("valid pattern")
});

#[derive(Debug, PartialEq)]
pub(super) struct Entry {
    pub name: String,
    pub kind: &'static str,
    pub size: Option<u64>,
    pub modified: Option<String>,
}

impl Entry {
    pub fn output(self, folder: &str) -> Value {
        json!({
            "path": join(folder, &self.name),
            "name": self.name,
            "type": self.kind,
            "size": self.size,
            "modifiedAt": self.modified,
        })
    }
}

pub(super) fn join(folder: &str, name: &str) -> String {
    match folder.trim_end_matches('/') {
        "" if folder.is_empty() => name.into(),
        "." => name.into(),
        folder => format!("{folder}/{name}"),
    }
}

/// Fail on anything unreadable, so that a flow never mistakes a partial list for a complete one.
pub(super) fn parse(text: &str, facts: bool) -> Result<Vec<Entry>, String> {
    let mut entries = Vec::new();
    for line in text.lines().filter(|line| !line.trim().is_empty()) {
        let entry = if facts {
            mlsd(line)
        } else if is_total(line) {
            continue;
        } else {
            unix(line).or_else(|| windows(line)).map(Some)
        };
        let Some(entry) = entry else {
            let line: String = line.chars().take(120).collect();
            return Err(format!(
                "the server's folder listing has an unknown format: {line:?}"
            ));
        };
        let Some(entry) = entry.filter(|entry| !matches!(entry.name.as_str(), "." | "..")) else {
            continue;
        };
        if entry.name.is_empty() || entry.name.contains(['/', '\0']) {
            return Err("the server's folder listing contains an invalid file name".into());
        }
        if entries.len() == MAX_ENTRIES {
            return Err("the folder has more than 10,000 entries".into());
        }
        entries.push(entry);
    }
    Ok(entries)
}

fn is_total(line: &str) -> bool {
    let mut words = line.split_whitespace();
    words.next().is_some_and(|word| !word.contains('-'))
        && words
            .next()
            .is_some_and(|word| word.bytes().all(|b| b.is_ascii_digit()))
        && words.next().is_none()
}

/// `Some(None)` is the folder itself or its parent.
fn mlsd(line: &str) -> Option<Option<Entry>> {
    let (facts, name) = line.split_once(' ')?;
    let mut entry = Entry {
        name: name.into(),
        kind: "other",
        size: None,
        modified: None,
    };
    for fact in facts.split(';').filter(|fact| !fact.is_empty()) {
        let (key, value) = fact.split_once('=')?;
        match key.to_ascii_lowercase().as_str() {
            "type" => {
                let kind = value.to_ascii_lowercase();
                entry.kind = match kind.as_str() {
                    "cdir" | "pdir" => return Some(None),
                    "file" => "file",
                    "dir" => "directory",
                    _ if kind.contains("link") => "link",
                    _ => "other",
                };
            }
            "size" => entry.size = value.parse().ok(),
            // RFC 3659 times are UTC.
            "modify" => {
                entry.modified = value
                    .get(..14)
                    .and_then(|v| chrono::NaiveDateTime::parse_from_str(v, "%Y%m%d%H%M%S").ok())
                    .map(|time| time.format("%Y-%m-%dT%H:%M:%SZ").to_string());
            }
            _ => {}
        }
    }
    if entry.kind != "file" {
        entry.size = None;
    }
    Some(Some(entry))
}

// `LIST` times have neither a time zone nor, for recent files, a year. Report none.
fn unix(line: &str) -> Option<Entry> {
    let parts = UNIX.captures(line)?;
    let (kind, name) = match &parts[1] {
        "-" => ("file", &parts[3]),
        "d" => ("directory", &parts[3]),
        "l" => (
            "link",
            parts[3]
                .split_once(" -> ")
                .map_or(&parts[3], |(name, _)| name),
        ),
        _ => ("other", &parts[3]),
    };
    Some(Entry {
        name: name.into(),
        kind,
        size: (kind == "file").then(|| parts[2].parse().ok()).flatten(),
        modified: None,
    })
}

fn windows(line: &str) -> Option<Entry> {
    let parts = WINDOWS.captures(line)?;
    let kind = match &parts[1] {
        "<DIR>" => "directory",
        size if size.starts_with('<') => "link",
        _ => "file",
    };
    Some(Entry {
        name: parts[2].into(),
        kind,
        size: (kind == "file")
            .then(|| parts[1].replace([',', '.'], "").parse().ok())
            .flatten(),
        modified: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, kind: &'static str, size: Option<u64>) -> Entry {
        Entry {
            name: name.into(),
            kind,
            size,
            modified: None,
        }
    }

    #[test]
    fn mlsd_facts() {
        let text = "type=cdir;modify=20261223160303; .\r\n\
            Type=pdir; ..\r\n\
            modify=20261223160303.123;type=file;size=12; Bestellung März  2026.csv\r\n\
            type=dir;sizd=4096;modify=bad; Archiv; alt\r\n\
            type=OS.unix=slink:/x;size=3; latest\r\n\
            type=file; unknown size\r\n";
        let entries = parse(text, true).unwrap();
        assert_eq!(entries.len(), 4);
        assert_eq!(entries[0].name, "Bestellung März  2026.csv");
        assert_eq!(entries[0].size, Some(12));
        assert_eq!(entries[0].modified.as_deref(), Some("2026-12-23T16:03:03Z"));
        assert_eq!(entries[1], entry("Archiv; alt", "directory", None));
        assert_eq!(entries[2], entry("latest", "link", None));
        assert_eq!(entries[3], entry("unknown size", "file", None));
    }

    #[test]
    fn unix_lists() {
        let text = "total 12\r\n\
            drwxr-xr-x    2 1000     1000         4096 Dec 23 16:02 .\r\n\
            -rw-------    1 1000     1000       300000 Dec 23 16:02 Bestellung März 2026.csv\r\n\
            -rw-r--r--.   1 www data domain users  7 Jan  5  2025  leading space\r\n\
            drwxr-xr-x    2 ftp      ftp          4096 Dec 23  2025 123 Jan 01 2025 x\r\n\
            lrwxrwxrwx    1 ftp      ftp             9 23 Dez 16:02 latest -> data/new\r\n\
            crw-rw-rw-    1 root     root       1,   3 Dec 23 16:02 null\r\n\
            -rw-r--r--    1 group 5 2026-12-23 16:02 iso.txt\r\n";
        assert_eq!(
            parse(text, false).unwrap(),
            [
                entry("Bestellung März 2026.csv", "file", Some(300_000)),
                entry(" leading space", "file", Some(7)),
                entry("123 Jan 01 2025 x", "directory", None),
                entry("latest", "link", None),
                entry("null", "other", None),
                entry("iso.txt", "file", Some(5)),
            ]
        );
    }

    #[test]
    fn windows_lists() {
        let text = "12-23-26  04:02PM       <DIR>          Archiv 2025\r\n\
            12-23-2026  16:02            1,234,567 Bestellung März.csv\r\n\
            12-23-26  04:02PM       <JUNCTION>     link\r\n";
        assert_eq!(
            parse(text, false).unwrap(),
            [
                entry("Archiv 2025", "directory", None),
                entry("Bestellung März.csv", "file", Some(1_234_567)),
                entry("link", "link", None),
            ]
        );
    }

    #[test]
    fn unreadable_unsafe_and_long_lists_fail() {
        for (text, facts) in [
            ("no listing at all", false),
            ("-rw-r--r-- 1 a a 5 Dec 23 16:02 ../../etc/passwd", false),
            ("type=file; a/b", true),
            ("nofacts", true),
        ] {
            assert!(parse(text, facts).is_err(), "{text}");
        }
        let many = "type=file; a\n".repeat(MAX_ENTRIES);
        assert_eq!(parse(&many, true).unwrap().len(), MAX_ENTRIES);
        assert!(parse(&format!("{many}type=file; a"), true).is_err());
        assert!(parse("", false).unwrap().is_empty());
    }

    #[test]
    fn paths_keep_the_folder_as_written() {
        for (folder, path) in [
            ("", "a"),
            (".", "a"),
            ("./", "a"),
            ("/", "/a"),
            ("in/", "in/a"),
            ("/in", "/in/a"),
        ] {
            assert_eq!(join(folder, "a"), path);
        }
    }
}
