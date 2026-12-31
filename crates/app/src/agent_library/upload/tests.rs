use super::*;
use std::io::Write;
use zip::{ZipWriter, write::SimpleFileOptions};

const DOC: &[u8] = include_bytes!("../../../../../examples/agent-skills/SKILL.md");

fn archive(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    for (path, data) in entries {
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        zip.start_file(path, options).unwrap();
        zip.write_all(data).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

#[test]
fn archives_have_the_same_text_as_the_standalone_document() {
    let raw = parse("SKILL.md", DOC).unwrap();
    assert_eq!(
        raw.description,
        "Investigate an order status question before drafting a customer reply."
    );
    assert_eq!(raw.name, "triage-ticket");
    let mut stored = ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    stored.add_directory("ticket/", options).unwrap();
    stored.start_file("ticket/SKILL.md", options).unwrap();
    stored.write_all(DOC).unwrap();
    let stored = stored.finish().unwrap().into_inner();
    assert_eq!(
        parse("ticket.skill", &stored).unwrap().instructions,
        raw.instructions
    );
    for (name, root) in [("test.ZIP", ""), ("test.Skill", "ticket/")] {
        let bytes = archive(&[
            (&format!("{root}SKILL.md"), DOC),
            (&format!("{root}refs/note.txt"), b"ignored"),
        ]);
        let preview = parse(name, &bytes).unwrap();
        assert_eq!(preview.omitted, [format!("{root}refs/note.txt")]);
        assert_eq!(preview.instructions, raw.instructions);
        assert_eq!(preview.name, raw.name);
    }
}

#[test]
fn rejects_unsupported_paths_payloads_and_layouts() {
    for path in [
        "../note.md",
        "/note.md",
        "C:/note.md",
        "a\\note.md",
        "dir//note.md",
        "a/./note.md",
        "scripts/example.md",
        "a/script.sh",
        "SKILL.md/note.md",
        "more.zip",
        "more/SKILL.md",
        "skill.MD",
    ] {
        let bytes = archive(&[("SKILL.md", DOC), (path, DOC)]);
        assert!(parse("a.skill", &bytes).is_err(), "{path}");
    }
    for bytes in [
        archive(&[("other.md", DOC)]),
        archive(&[("a/b/SKILL.md", DOC)]),
        archive(&[("a/SKILL.md", DOC), ("b/note.txt", DOC)]),
        archive(&[("SKILL.md", DOC), ("ref.md", DOC), ("REF.md", DOC)]),
        archive(&[("SKILL.md", DOC), ("ref.txt", b"binary\0")]),
        archive(&[("SKILL.md", &[0xff])]),
        archive(&[("SKILL.md", &[b'a'; MAX_DOCUMENT + 1])]),
        archive(&[
            ("SKILL.md", DOC),
            ("ref.txt", &vec![b'a'; MAX_EXPANDED as usize]),
        ]),
    ] {
        assert!(parse("a.zip", &bytes).is_err());
    }
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    zip.add_symlink("SKILL.md", "other", SimpleFileOptions::default())
        .unwrap();
    assert!(parse("a.zip", &zip.finish().unwrap().into_inner()).is_err());
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    zip.start_file(
        "SKILL.md",
        SimpleFileOptions::default().unix_permissions(0o755),
    )
    .unwrap();
    zip.write_all(DOC).unwrap();
    assert!(parse("a.zip", &zip.finish().unwrap().into_inner()).is_err());
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    for i in 0..65 {
        zip.add_directory(format!("dir{i}"), SimpleFileOptions::default())
            .unwrap();
    }
    assert!(
        parse("a.zip", &zip.finish().unwrap().into_inner())
            .unwrap_err()
            .to_string()
            .contains("64")
    );
}

#[test]
fn checks_actual_bytes_crc_and_header_consistency() {
    assert!(parse("bad.skill", DOC).is_err());
    assert!(parse("bad.zip", &vec![0; MAX_ARCHIVE + 1]).is_err());
    let bytes = archive(&[("SKILL.md", DOC)]);
    assert!(parse("bad.exe", &bytes).is_err());
    assert!(parse("bad.zip", &bytes[..bytes.len() - 10]).is_err());
    // Rewrite both names after writing, since ZipWriter rejects duplicates.
    let mut duplicate = archive(&[("SKILL.md", DOC), ("OTHER.md", DOC)]);
    for i in 0..=duplicate.len() - 8 {
        if &duplicate[i..i + 8] == b"OTHER.md" {
            duplicate[i..i + 8].copy_from_slice(b"SKILL.md");
        }
    }
    assert!(parse("bad.zip", &duplicate).is_err());
    let central = bytes.windows(4).position(|m| m == b"PK\x01\x02").unwrap();
    for (local, offset) in [(6, 8), (14, 16), (22, 24)] {
        let mut bad = bytes.clone();
        bad[local] ^= 1;
        bad[central + offset] ^= 1;
        assert!(parse("bad.zip", &bad).is_err());
    }
}

#[test]
fn front_matter_and_utf8_limits() {
    let folded = b"---\r\ndescription: >-\r\n  Support\r\n  orders\r\nlicense: MIT\r\nname: order\r\n---\r\nBody";
    let preview = parse("SKILL.md", folded).unwrap();
    assert_eq!(preview.description, "Support orders");
    assert_eq!(preview.ignored, ["license"]);
    let doc = |header: &str, body: &str| {
        format!("\u{feff}---\r\nname: test\r\n{header}\r\n---\r\n{body}")
    };
    let description = "🌍".repeat(1024);
    let valid = doc(
        &format!("description: '{description}'\nallowed-tools: [foo]"),
        "Body",
    );
    let preview = parse("SKILL.md", valid.as_bytes()).unwrap();
    assert_eq!(preview.description, description);
    assert_eq!(preview.ignored, ["allowed-tools"]);
    let too_long = doc(&format!("description: '{description}a'"), "Body");
    assert!(
        parse("SKILL.md", too_long.as_bytes())
            .unwrap_err()
            .to_string()
            .contains("1025 characters")
    );
    let folded = doc(
        &format!(
            "description: >\r\n  {}\r\n  {}",
            "ü".repeat(300),
            "ö".repeat(311)
        ),
        &"ä".repeat(8192),
    );
    let zip = archive(&[("example/SKILL.md", folded.as_bytes())]);
    let preview = parse("example.skill", &zip).unwrap();
    assert_eq!(
        preview.description,
        format!("{} {}\n", "ü".repeat(300), "ö".repeat(311))
    );
    assert_eq!(preview.instructions.len(), 16384);
    for header in [
        "name: two\ndescription: ok",
        "description: 123",
        "description: ok\nmetadata: [{Includes: file}]",
        "description: ''",
        "description: !unsafe text",
        "description: &ref ok\nother: *ref",
        "description: ok\nnested: [[[[[[[[[[[[[[[[1]]]]]]]]]]]]]]]]",
        "description: [",
    ] {
        assert!(
            parse("SKILL.md", doc(header, "Body").as_bytes()).is_err(),
            "{header}"
        );
    }
    for body in ["   ", "a\0b", &"ä".repeat(8193)] {
        assert!(parse("SKILL.md", doc("description: ok", body).as_bytes()).is_err());
    }
}
