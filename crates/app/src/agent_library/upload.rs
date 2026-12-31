//! A preview is transient. No filesystem, tool resolution or database writes.
use crate::{Error, Result};
use std::{
    collections::HashSet,
    io::{Cursor, Read},
};
use yaml_rust2::{
    Yaml, YamlLoader,
    parser::{Event, Parser},
};
use zip::{CompressionMethod, ZipArchive};

#[cfg(test)]
mod tests;

pub const MAX_ARCHIVE: usize = 1024 * 1024;
const MAX_DOCUMENT: usize = 20_000;
const MAX_EXPANDED: u64 = 4 * 1024 * 1024;
const INVALID_ZIP: &str =
    "Expected an intact, unencrypted ZIP with unique entries (store or deflate).";
const LAYOUT: &str = "Provide exactly one SKILL.md at the root or inside one enclosing folder.";
const YAML: &str = "Use one YAML mapping between --- lines, with unique keys, no aliases or tags and at most 16 levels.";

#[derive(Debug, serde::Serialize)]
pub struct Preview {
    pub name: String,
    pub description: String,
    pub instructions: String,
    pub ignored: Vec<String>,
    pub omitted: Vec<String>,
}

fn invalid(message: &str) -> Error {
    Error::Invalid(message.to_owned())
}

pub async fn preview(filename: String, bytes: Vec<u8>) -> Result<Preview> {
    tokio::task::spawn_blocking(move || parse(&filename, &bytes))
        .await
        .map_err(|_| invalid("Could not read the skill file."))?
}

fn parse(filename: &str, bytes: &[u8]) -> Result<Preview> {
    if filename == "SKILL.md" {
        return document(bytes, vec![]);
    }
    if !filename.rsplit_once('.').is_some_and(|(_, ext)| {
        ext.eq_ignore_ascii_case("zip") || ext.eq_ignore_ascii_case("skill")
    }) {
        return Err(invalid("Choose a .skill, .zip or SKILL.md file."));
    }
    if bytes.len() > MAX_ARCHIVE {
        return Err(invalid("Skill archive exceeds 1 MiB."));
    }
    let mut zip = ZipArchive::new(Cursor::new(bytes)).map_err(|_| invalid(INVALID_ZIP))?;
    if zip.len() > 64 {
        return Err(invalid(
            "Use at most 64 ZIP entries, including directories.",
        ));
    }
    if zip.offset() != 0 || zip.validate_header_consistency().is_err() {
        return Err(invalid(INVALID_ZIP));
    }
    let mut root = None;
    let mut paths = HashSet::new();
    let mut files = HashSet::new();
    let mut omitted = vec![];
    let mut manifest = None;
    let mut remaining = MAX_EXPANDED;
    for i in 0..zip.len() {
        let entry = zip.by_index(i).map_err(|_| invalid(INVALID_ZIP))?;
        let path = std::str::from_utf8(entry.name_raw())
            .map_err(|_| invalid("Use UTF-8 filenames."))?
            .to_owned();
        let dir = path.ends_with('/');
        let key = path.strip_suffix('/').unwrap_or(&path);
        let mode = entry.unix_mode().unwrap_or_default();
        let kind = mode & 0o170000;
        if path.len() > 1024
            || path.contains(['\\', ':'])
            || path.chars().any(char::is_control)
            || key
                .split('/')
                .any(|p| matches!(p, "" | "." | "..") || p.eq_ignore_ascii_case("scripts"))
            || !paths.insert(key.to_lowercase())
            || (kind != 0 && kind != if dir { 0o040000 } else { 0o100000 })
            || (!dir && mode & 0o111 != 0)
        {
            return Err(Error::Invalid(format!(
                "Unsafe, duplicate or unsupported ZIP entry: {:.160}",
                path
            )));
        }
        if entry.encrypted()
            || !matches!(
                entry.compression(),
                CompressionMethod::Stored | CompressionMethod::Deflated
            )
        {
            return Err(invalid(INVALID_ZIP));
        }
        let leaf = path.rsplit('/').next().unwrap_or_default();
        if !dir {
            files.insert(key.to_lowercase());
        }
        let is_manifest = leaf == "SKILL.md";
        if is_manifest {
            if manifest.is_some() || path.matches('/').count() > 1 {
                return Err(invalid(LAYOUT));
            }
            root = path.strip_suffix("SKILL.md").map(str::to_owned);
        } else if !dir {
            if leaf.eq_ignore_ascii_case("SKILL.md")
                || !(leaf == "LICENSE" || leaf.ends_with(".md") || leaf.ends_with(".txt"))
            {
                return Err(Error::Invalid(format!("Unsupported skill file: {path}")));
            }
            omitted.push(path.clone());
        }
        let size = entry.size();
        if size > remaining {
            return Err(invalid("Expanded ZIP exceeds 4 MiB."));
        }
        if is_manifest && size > MAX_DOCUMENT as u64 {
            return Err(invalid("SKILL.md exceeds 20,000 bytes."));
        }
        if dir && size != 0 {
            return Err(invalid(INVALID_ZIP));
        }
        // Read through EOF for CRC verification, stopping even if the declared size lies.
        let mut content = Vec::new();
        entry
            .take(size + 1)
            .read_to_end(&mut content)
            .map_err(|_| invalid(INVALID_ZIP))?;
        if content.len() as u64 != size {
            return Err(invalid(INVALID_ZIP));
        }
        remaining -= size;
        if is_manifest {
            manifest = Some(content);
        } else if content.contains(&0) || std::str::from_utf8(&content).is_err() {
            return Err(Error::Invalid(format!("Expected plain UTF-8 text: {path}")));
        }
    }
    let root = root.ok_or_else(|| invalid(LAYOUT))?;
    if zip
        .file_names_raw()
        .any(|path| !path.starts_with(root.as_bytes()))
    {
        return Err(invalid(LAYOUT));
    }
    // Implicit parent directories must not also be regular files.
    for path in &paths {
        if path
            .match_indices('/')
            .any(|(i, _)| files.contains(&path[..i]))
        {
            return Err(invalid("A ZIP path cannot be both a file and a folder."));
        }
    }
    document(&manifest.ok_or_else(|| invalid(LAYOUT))?, omitted)
}

fn document(bytes: &[u8], omitted: Vec<String>) -> Result<Preview> {
    if bytes.len() > MAX_DOCUMENT {
        return Err(invalid("SKILL.md exceeds 20,000 bytes."));
    }
    let text = std::str::from_utf8(bytes)
        .map_err(|_| invalid("SKILL.md requires UTF-8."))?
        .replace("\r\n", "\n");
    let (marker, rest) = text
        .strip_prefix('\u{feff}')
        .unwrap_or(&text)
        .split_once('\n')
        .ok_or_else(|| invalid(YAML))?;
    if marker.trim_end() != "---" || text.contains('\0') {
        return Err(invalid(YAML));
    }
    let mut lines = rest.split_inclusive('\n');
    let header = lines
        .by_ref()
        .take_while(|line| line.trim_end() != "---")
        .collect::<String>();
    let instructions = lines.collect::<String>();
    // Limit parser events before constructing the YAML tree or resolving aliases.
    let mut parser = Parser::new_from_str(&header);
    let mut depth = 0;
    loop {
        match parser.next_token().map_err(|_| invalid(YAML))?.0 {
            Event::StreamEnd => break,
            Event::MappingStart(_, None) | Event::SequenceStart(_, None) if depth < 16 => {
                depth += 1
            }
            Event::MappingEnd | Event::SequenceEnd => depth -= 1,
            Event::Scalar(s, _, _, None) if !s.contains('\0') => (),
            Event::StreamStart | Event::DocumentStart | Event::DocumentEnd => (),
            _ => return Err(invalid(YAML)),
        }
    }
    let docs = YamlLoader::load_from_str(&header).map_err(|_| invalid(YAML))?;
    let [doc @ Yaml::Hash(fields)] = docs.as_slice() else {
        return Err(invalid(YAML));
    };
    check_keys(doc)?;
    let name = doc["name"]
        .as_str()
        .ok_or_else(|| invalid("Provide a string name."))?;
    let description = doc["description"]
        .as_str()
        .ok_or_else(|| invalid("Provide a string description."))?;
    super::validate_text(name, description, &instructions)?;
    let ignored = fields
        .keys()
        .filter_map(Yaml::as_str)
        .filter(|k| !matches!(*k, "name" | "description"))
        .map(str::to_owned)
        .collect();
    Ok(Preview {
        name: name.into(),
        description: description.into(),
        instructions,
        ignored,
        omitted,
    })
}

fn check_keys(value: &Yaml) -> Result<()> {
    match value {
        Yaml::Hash(map) => {
            for (key, value) in map {
                let key = key.as_str().ok_or_else(|| invalid(YAML))?;
                if matches!(
                    key.to_ascii_lowercase().as_str(),
                    "script" | "scripts" | "include" | "includes"
                ) {
                    return Err(invalid("Scripts and includes are not supported."));
                }
                check_keys(value)?;
            }
        }
        Yaml::Array(items) => {
            for item in items {
                check_keys(item)?;
            }
        }
        _ => (),
    }
    Ok(())
}
