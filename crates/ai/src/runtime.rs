use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{Message, Tool, Usage};

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SkillBinding {
    pub id: String,
    #[serde(default)]
    pub bindings: std::collections::BTreeMap<String, String>,
}

pub fn skill_bindings(value: &Value) -> Result<Vec<SkillBinding>, String> {
    let skills: Vec<SkillBinding> = match value {
        Value::Null => return Ok(Vec::new()),
        Value::String(s) if s.trim().is_empty() => return Ok(Vec::new()),
        Value::String(s) => serde_json::from_str(s),
        value => serde_json::from_value(value.clone()),
    }
    .map_err(|_| "skills must be an array of revision IDs and bindings")?;
    let mut ids = std::collections::BTreeSet::new();
    if skills.len() > 8
        || skills
            .iter()
            .any(|s| !ids.insert(&s.id) || s.bindings.len() > 15)
    {
        return Err(
            "select at most eight distinct skill revisions with up to 15 bindings each".into(),
        );
    }
    Ok(skills)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Step {
    pub message: Message,
    pub created_at: chrono::DateTime<chrono::Utc>,
    #[serde(default)]
    pub usage: Option<Usage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<Value>,
}

impl Step {
    /// Omit opaque continuation data when presenting an agent step to a user.
    pub fn without_provider_state(mut self) -> Self {
        if let Some(trace) = &self.tool
            && trace.get("skill").is_some()
            && let Message::Tool { content, .. } = &mut self.message
        {
            *content = trace["skill"].to_string();
        }
        if let Message::Assistant { calls, .. } = &mut self.message {
            for call in calls {
                call.gemini_thought_signature = None;
            }
        }
        self
    }
}

pub enum FlowToolResult {
    Waiting,
    Output(Vec<Value>),
}

#[derive(Debug)]
pub struct VectorInput {
    pub id: String,
    pub embedding: Vec<f32>,
    pub metadata: Value,
}

#[derive(Debug)]
pub struct DocumentVectors {
    pub source_id: String,
    pub chunks: Vec<VectorInput>,
}

#[derive(Debug, Serialize)]
pub struct VectorMatch {
    pub id: String,
    pub metadata: Value,
    pub distance: f64,
    pub rank: usize,
}

pub enum ToolDecision {
    Run,
    Sample(Value),
    Waiting,
}

/// Scope for a single node attempt, supplied by the worker.
#[async_trait::async_trait]
pub trait Runtime: Send + Sync {
    fn preview(&self) -> Option<&Value> {
        None
    }
    fn preview_wait_ms(&self) -> i64 {
        0
    }
    async fn review(&self, _ordinal: usize, _request: Value) -> Result<ToolDecision, String> {
        Err("preview policy unavailable".into())
    }
    async fn skill(&self, _binding: &SkillBinding, _body: bool) -> Result<Value, String> {
        Err("skill library unavailable".into())
    }
    async fn reserve_remote(&self, _item: usize, _ordinal: usize) -> Result<(), String> {
        Err("remote tool checkpoint unavailable".into())
    }
    async fn steps(&self, item: usize) -> Result<Vec<Step>, String>;
    async fn append_step(&self, item: usize, ordinal: usize, step: &Step) -> Result<(), String>;
    async fn within_budget(&self) -> Result<bool, String>;
    async fn memory(&self, session: &str) -> Result<Vec<Message>, String>;
    async fn remember(
        &self,
        session: &str,
        item: usize,
        messages: &[Message],
    ) -> Result<(), String>;
    async fn flow_tool(&self, flow: &str, name: &str) -> Result<Tool, String>;
    async fn call_flow(
        &self,
        flow: &str,
        item: usize,
        ordinal: usize,
        input: Value,
        deadline: chrono::DateTime<chrono::Utc>,
    ) -> Result<FlowToolResult, String>;
    async fn upsert_vectors(
        &self,
        collection: &str,
        vectors: Vec<VectorInput>,
    ) -> Result<(), String>;
    async fn replace_documents(
        &self,
        collection: &str,
        documents: Vec<DocumentVectors>,
    ) -> Result<(), String>;
    async fn find_vectors(
        &self,
        collection: &str,
        embedding: &[f32],
        filter: &Value,
        limit: u32,
    ) -> Result<Vec<VectorMatch>, String>;
}
