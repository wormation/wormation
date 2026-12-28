//! Provider-neutral model requests. Only transport adapters handle secrets.

mod provider;
mod runtime;
mod schema;

pub use provider::Client;
pub use provider::decision::{Choice, Decision, DecisionModel, Level, Question, QuestionKind};
pub use runtime::{
    DocumentVectors, FlowToolResult, Runtime, SkillBinding, Step, ToolDecision, VectorInput,
    VectorMatch, skill_bindings,
};
pub use schema::Schema;

pub mod inventory;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use wormation_credentials::descriptor::{OPENROUTER_API, OPPER_API};

pub const CHAT_CREDENTIALS: &[&str] = &[
    "anthropicApi",
    "openAiApi",
    "ollama",
    OPPER_API,
    OPENROUTER_API,
];
pub const EMBEDDING_CREDENTIALS: &[&str] = &["openAiApi", "ollama", OPPER_API, OPENROUTER_API];
pub const DECISION_CREDENTIALS: &[&str] = &["openAiApi", OPPER_API, OPENROUTER_API];
pub const MAX_RESPONSE_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_OUTPUT_TOKENS: u32 = 8192;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelPurpose {
    Chat,
    Embedding,
    Decision,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("select a compatible AI provider credential")]
    Credential,
    #[error("the credential has an invalid provider base URL")]
    Endpoint,
    #[error("the provider endpoint is blocked by the network policy")]
    Blocked,
    #[error("AI provider connection failed")]
    Transport,
    #[error("AI provider returned HTTP {0}")]
    Http(u16),
    #[error("AI provider rejected the request (HTTP {0}); {1}")]
    Rejected(u16, &'static str),
    #[error("AI gateway returned an upstream error: {0}")]
    Upstream(&'static str),
    #[error("AI provider response exceeded {MAX_RESPONSE_BYTES} bytes")]
    ResponseSize,
    #[error("AI provider returned an unsupported response: {0}")]
    Response(&'static str),
    #[error("AI provider request exceeds its size limit")]
    RequestSize,
    #[error("this provider does not implement embeddings")]
    NoEmbeddings,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: Value,
    /// Opaque continuation data for Gemini. Only the matching provider replays it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) gemini_thought_signature: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "role", rename_all = "snake_case")]
pub enum Message {
    User { text: String },
    Assistant { text: String, calls: Vec<ToolCall> },
    Tool { id: String, content: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Tool {
    pub name: String,
    pub description: String,
    pub schema: Value,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    // Keep accounting metadata out of node output, checkpoints and assistant replies.
    #[serde(skip)]
    pub detail: Option<inventory::Detail>,
    pub model: String,
    pub input_tokens: u64,
    pub output_tokens: u64,
    #[serde(default)]
    pub cost_micros: Option<u64>,
}

impl Usage {
    pub fn add(&mut self, usage: Self) {
        // A node resolves one credential and one requested model for the entire batch.
        if let Some(detail) = usage.detail {
            if let Some(total) = &mut self.detail {
                total.requests += detail.requests;
                total.priced += detail.priced;
                total.reported += detail.reported;
                total.reported_micros =
                    total.reported_micros.saturating_add(detail.reported_micros);
            } else {
                self.detail = Some(detail);
            }
        }
        self.model = usage.model;
        self.input_tokens = self.input_tokens.saturating_add(usage.input_tokens);
        self.output_tokens = self.output_tokens.saturating_add(usage.output_tokens);
        if let Some(cost) = usage.cost_micros {
            self.cost_micros = Some(self.cost_micros.unwrap_or_default().saturating_add(cost));
        }
    }
}
#[derive(Debug)]
pub struct Chat<'a> {
    pub model: &'a str,
    pub system: &'a str,
    pub messages: &'a [Message],
    pub tools: &'a [Tool],
    pub schema: Option<&'a Value>,
    pub max_tokens: u32,
    pub temperature: Option<f32>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Completion {
    pub text: String,
    pub calls: Vec<ToolCall>,
    pub usage: Usage,
}

#[derive(Debug)]
pub struct Embedding {
    pub vectors: Vec<Vec<f32>>,
    pub usage: Usage,
}

#[async_trait::async_trait]
pub trait ChatModel: Send + Sync {
    async fn complete(&self, request: Chat<'_>) -> Result<Completion, Error>;
}

#[async_trait::async_trait]
pub trait EmbeddingModel: Send + Sync {
    async fn embed(&self, model: &str, input: &[String]) -> Result<Embedding, Error>;
}
