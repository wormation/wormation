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
