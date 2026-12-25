use std::{iter::Peekable, str::Chars};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SlugLanguage {
    Unicode,
    German,
}

impl SlugLanguage {
    pub(crate) fn from_tag(tag: &str) -> Option<Self> {
        let language = if let Some((language, region)) = tag.split_once('-') {
            if region.len() != 2 || !region.bytes().all(|b| b.is_ascii_alphabetic()) {
                return None;
            }
            language
        } else {
            tag
        };
        language.eq_ignore_ascii_case("de").then_some(Self::German)
    }
}

fn german(c: char, rest: &mut Peekable<Chars<'_>>) -> Option<&'static str> {
    match c {
        'ä' | 'Ä' => Some("ae"),
        'ö' | 'Ö' => Some("oe"),
        'ü' | 'Ü' => Some("ue"),
        'ß' | 'ẞ' => Some("ss"),
        'a' | 'A' if rest.next_if_eq(&'\u{308}').is_some() => Some("ae"),
        'o' | 'O' if rest.next_if_eq(&'\u{308}').is_some() => Some("oe"),
        'u' | 'U' if rest.next_if_eq(&'\u{308}').is_some() => Some("ue"),
        _ => None,
    }
}

/// Shared with Transform Text. Callers enforce their own input and output limits.
pub fn slug(text: &str, language: SlugLanguage) -> String {
    let mut chars = text.chars().peekable();
    let mut out = String::new();
    let mut start = true;
    let mut lower = false;
    while let Some(c) = chars.next() {
        if !c.is_alphanumeric() {
            start = true;
            continue;
        }
        // Use the source letter for case transitions, even when it expands.
        if !out.is_empty() && (start || (lower && c.is_uppercase())) {
            out.push('-');
        }
        if language == SlugLanguage::German
            && let Some(replacement) = german(c, &mut chars)
        {
            out.push_str(replacement);
        } else {
            out.extend(c.to_lowercase());
        }
        lower = c.is_lowercase();
        start = false;
    }
    out
}
