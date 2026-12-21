use std::collections::BTreeSet;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{Error, Kind, Result};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RatingGlyph {
    #[default]
    Star,
    Heart,
    Circle,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CheckboxGlyph {
    #[default]
    Check,
    X,
    Dot,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ColorSwatch {
    pub color: String,
    pub name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SelectOption {
    pub key: String,
    pub label: String,
    pub color: Option<String>,
    #[serde(default)]
    pub archived: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FieldSettings {
    Decimal {
        precision: i32,
        scale: i32,
    },
    Rating {
        #[serde(default = "default_rating_max")]
        max: i32,
        #[serde(default)]
        glyph: RatingGlyph,
        color: Option<String>,
    },
    Color {
        #[serde(default)]
        swatches: Vec<ColorSwatch>,
    },
    Checkbox {
        #[serde(default)]
        glyph: CheckboxGlyph,
        color: Option<String>,
    },
    SingleSelect {
        options: Vec<SelectOption>,
    },
    MultiSelect {
        options: Vec<SelectOption>,
    },
}

const fn default_rating_max() -> i32 {
    5
}

pub(super) fn rating_max(settings: Option<&FieldSettings>) -> i32 {
    match settings {
        Some(FieldSettings::Rating { max, .. }) => *max,
        _ => default_rating_max(),
    }
}

pub(super) fn normalize_color(value: &str) -> Option<String> {
    let digits = value.strip_prefix('#').unwrap_or(value);
    (digits.len() == 6 && digits.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .then(|| format!("#{}", digits.to_ascii_uppercase()))
}

fn color(value: &str) -> Result<String> {
    normalize_color(value)
        .ok_or_else(|| Error::Invalid("enter a six-digit hex color (#RRGGBB)".into()))
}

fn optional_color(value: &mut Option<String>) -> Result<()> {
    *value = value.as_deref().map(color).transpose()?;
    Ok(())
}

pub(super) fn validate(
    kind: Kind,
    mut settings: Option<FieldSettings>,
    previous: Option<&FieldSettings>,
) -> Result<Option<FieldSettings>> {
    if kind == Kind::Decimal {
        let next = settings
            .or_else(|| previous.cloned())
            .unwrap_or(FieldSettings::Decimal {
                precision: 19,
                scale: 4,
            });
        let FieldSettings::Decimal { precision, scale } = next else {
            return Err(Error::Invalid("expected Decimal settings".into()));
        };
        if !(1..=38).contains(&precision) || !(0..=precision).contains(&scale) {
            return Err(Error::Invalid(
                "Decimal precision must be 1–38 and scale must be 0–precision".into(),
            ));
        }
        if let Some(FieldSettings::Decimal {
            precision: p,
            scale: s,
        }) = previous
            && (*p, *s) != (precision, scale)
        {
            return Err(Error::Invalid(
                "Decimal precision and scale are fixed at creation".into(),
            ));
        }
        return Ok(Some(next));
    }
    match (kind, settings.as_mut()) {
        (Kind::SingleSelect | Kind::MultiSelect, None) => {
            return Err(Error::Invalid("add at least one active option".into()));
        }
        (_, None) => {}
        (Kind::Boolean, Some(FieldSettings::Checkbox { color, .. })) => optional_color(color)?,
        (Kind::Rating, Some(FieldSettings::Rating { max, color, .. })) => {
            if !(2..=10).contains(max) {
                return Err(Error::Invalid(
                    "rating maximum must be between 2 and 10".into(),
                ));
            }
            optional_color(color)?;
        }
        (Kind::Color, Some(FieldSettings::Color { swatches })) => {
            if swatches.len() > 24 {
                return Err(Error::Invalid(
                    "a color palette allows at most 24 custom swatches".into(),
                ));
            }
            let mut used = BTreeSet::new();
            for swatch in swatches {
                swatch.color = color(&swatch.color)?;
                if !used.insert(swatch.color.clone()) {
                    return Err(Error::Invalid("custom swatch colors must be unique".into()));
                }
                swatch.name = swatch
                    .name
                    .as_deref()
                    .map(str::trim)
                    .filter(|name| !name.is_empty())
                    .map(str::to_owned);
                if swatch
                    .name
                    .as_deref()
                    .is_some_and(|name| name.chars().count() > 60 || name.contains('\0'))
                {
                    return Err(Error::Invalid(
                        "swatch names may contain at most 60 characters".into(),
                    ));
                }
            }
        }
        (Kind::SingleSelect, Some(FieldSettings::SingleSelect { options }))
        | (Kind::MultiSelect, Some(FieldSettings::MultiSelect { options })) => {
            validate_options(options, previous)?
        }
        _ => {
            return Err(Error::Invalid(
                "field settings do not match the column type".into(),
            ));
        }
    }
    Ok(settings)
}

fn validate_options(options: &mut [SelectOption], previous: Option<&FieldSettings>) -> Result<()> {
    if options.len() > 100 || !options.iter().any(|option| !option.archived) {
        return Err(Error::Invalid(
            "select fields allow up to 100 options and require at least one active option".into(),
        ));
    }
    let mut keys = BTreeSet::new();
    let mut labels = BTreeSet::new();
    for option in options {
        if option.key.len() > 64
            || !option
                .key
                .bytes()
                .next()
                .is_some_and(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
            || !option.key.bytes().all(|byte| {
                byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'-' | b'_')
            })
        {
            return Err(Error::Invalid("option keys start with a lowercase ASCII letter or digit and use at most 64 lowercase letters, digits, underscores, or hyphens".into()));
        }
        if !keys.insert(option.key.as_str()) {
            return Err(Error::Invalid("option keys must be unique".into()));
        }
        option.label = option.label.trim().to_owned();
        if option.label.is_empty()
            || option.label.chars().count() > 100
            || option.label.contains('\0')
        {
            return Err(Error::Invalid(
                "option labels must contain 1–100 characters".into(),
            ));
        }
        if !labels.insert(option.label.to_lowercase()) {
            return Err(Error::Invalid(
                "option labels must be unique, ignoring case".into(),
            ));
        }
        optional_color(&mut option.color)?;
    }
    if let Some(FieldSettings::SingleSelect { options } | FieldSettings::MultiSelect { options }) =
        previous
        && options
            .iter()
            .any(|option| !keys.contains(option.key.as_str()))
    {
        return Err(Error::Conflict(
            "existing option keys cannot be changed or removed; archive the option instead".into(),
        ));
    }
    Ok(())
}
