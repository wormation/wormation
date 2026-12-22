//! Maps the positions Boa reports back to the source in the editor.

/// Shares the first line with the source, so line numbers match the editor.
pub const PREFIX: &str = "(function(items, $json, $index) {";

/// Boa ends a syntax error with `at line L, col C`. No script code has run yet.
pub fn parse_error(text: &str) -> String {
    const LOCATION: &str = "at line 1, col ";
    match text.rfind(LOCATION) {
        Some(start) => correct_column(text, start + LOCATION.len()),
        None => text.into(),
    }
}

/// Boa appends a location to the message, followed by one line per stack frame.
/// Correct only these, so text thrown by the script stays as written.
pub fn runtime_error(text: &str) -> String {
    let mut text = text.to_owned();
    let mut end = text.len();
    loop {
        let start = text[..end].rfind('\n').map_or(0, |newline| newline + 1);
        let line = &text[start..end];
        let frame = line.starts_with("    at ");
        if let Some(location) = line.rfind(" (unknown at :1:") {
            let column = location + " (unknown at :1:".len();
            let digits = line[column..].strip_suffix(')').unwrap_or_default();
            if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
                text = correct_column(&text, start + column);
            }
        }
        if !frame || start == 0 {
            return text;
        }
        end = start - 1;
    }
}

fn correct_column(text: &str, start: usize) -> String {
    let digits = text[start..].bytes().take_while(u8::is_ascii_digit).count();
    let (column, rest) = text[start..].split_at(digits);
    match column.parse::<usize>() {
        Ok(column) if column > PREFIX.len() => {
            format!("{}{}{rest}", &text[..start], column - PREFIX.len())
        }
        _ => text.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corrects_only_first_line_columns_reported_by_the_engine() {
        assert_eq!(
            parse_error("SyntaxError: unexpected token ';' at line 1, col 42 (native)"),
            "SyntaxError: unexpected token ';' at line 1, col 9 (native)"
        );
        let second = "SyntaxError: unexpected token ';' at line 2, col 42 (native)";
        assert_eq!(parse_error(second), second);
        assert_eq!(
            runtime_error(
                "Error: x (unknown at :1:50)\n    at f (unknown at :1:50)\n    at <main> (unknown at :2:40)"
            ),
            "Error: x (unknown at :1:17)\n    at f (unknown at :1:17)\n    at <main> (unknown at :2:40)"
        );
        // The message ends before the location that Boa appends.
        assert_eq!(
            runtime_error(
                "Error: at line 1, col 99 (unknown at :1:99) (unknown at :1:40)\n    at <main> (unknown at :1:40)"
            ),
            "Error: at line 1, col 99 (unknown at :1:99) (unknown at :1:7)\n    at <main> (unknown at :1:7)"
        );
        assert_eq!(
            runtime_error("\"plain at line 1, col 99\""),
            "\"plain at line 1, col 99\""
        );
    }
}
