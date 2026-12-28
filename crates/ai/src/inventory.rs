//! Public identifiers only. Never persist endpoint URLs or infer a gateway's upstream.
use super::{OPENROUTER_API, OPPER_API};
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Detail {
    pub credential: Uuid,
    pub provider: &'static str,
    pub requested: String,
    pub requests: i64,
    pub priced: i64,
    // At capture time all other priced calls are estimates. Old database
    // rows have no source, so this subtraction is only valid before storage.
    pub reported: i64,
    pub reported_micros: u64,
}

pub fn provider(kind: &str, base: &str) -> &'static str {
    let url = wormation_credentials::edit::ai_base(kind, base).ok();
    match (kind, url.as_ref().map(|u| u.as_str()).unwrap_or_default()) {
        (OPPER_API, _) => "Opper",
        (OPENROUTER_API, _) => "OpenRouter",
        ("openAiApi", "https://api.openai.com/v1/") => "OpenAI",
        ("openAiApi", "https://api.deepseek.com/" | "https://api.deepseek.com/v1/") => "DeepSeek",
        ("openAiApi", "https://generativelanguage.googleapis.com/v1beta/openai/") => "Gemini",
        ("anthropicApi", "https://api.anthropic.com/v1/") => "Anthropic",
        ("ollama", _) => "Ollama",
        _ => "Custom",
    }
}

pub fn fallback(kind: &str, node: &str) -> Option<&'static str> {
    if kind != "anthropicApi" {
        return None;
    }
    match node {
        "ai.agent" => Some("claude-opus-5-5"),
        "ai.extract" | "ai.classify" => Some("claude-haiku-5-5"),
        "ai.chat" | "ai.embed" => Some("claude-sonnet-5-5"),
        _ => None,
    }
}

pub fn safe_model(model: &str) -> bool {
    !model.is_empty()
        && model.len() <= 200
        && !model.contains(['{', '}'])
        && !model.contains("://")
        && !model.chars().any(char::is_control)
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct Notice {
    pub status: &'static str,
    pub announced: &'static str,
    pub shutdown: &'static str,
    pub replacement: &'static str,
    pub url: &'static str,
    pub reviewed: &'static str,
}

pub fn notice(provider: &str, model: &str, today: &str) -> Option<Notice> {
    if provider != "OpenAI" {
        return None;
    }
    let (announced, shutdown, replacement) = match model {
        "gpt-4o"
        | "gpt-4o-2024-08-06"
        | "gpt-4o-2024-11-20"
        | "gpt-4o-mini"
        | "gpt-4o-mini-2024-07-18"
        | "gpt-4.1"
        | "gpt-4.1-2025-04-14"
        | "gpt-4.1-mini"
        | "gpt-4.1-mini-2025-04-14" => ("2026-10-14", "2027-01-14", "gpt-6-luna"),
        "gpt-4" | "gpt-4-0613" | "gpt-4-1106-preview" => {
            ("2026-04-22", "2026-10-23", "gpt-5.6-sol")
        }
        "gpt-3.5-turbo" | "gpt-3.5-turbo-0125" => ("2026-04-22", "2026-10-23", "gpt-5.6-terra"),
        "gpt-5" | "gpt-5-2025-08-07" | "o3" | "o3-2025-04-16" => {
            ("2026-06-11", "2026-12-11", "gpt-6.2-sol")
        }
        _ => return None,
    };
    (today >= announced).then_some(Notice {
        status: if today >= shutdown {
            "Retired"
        } else {
            "Deprecated"
        },
        announced,
        shutdown,
        replacement,
        url: "https://developers.openai.com/api/docs/deprecations/",
        reviewed: "2026-12-28",
    })
}
