use chrono::{DateTime, Utc};
use serde_json::Value;
use wormation_ai::{FlowToolResult, Message, Runtime, Step, Tool, VectorInput, VectorMatch};
use wormation_db::{DbError, PgPool, ai, flows, subflows};
use wormation_triggers::subflow;

pub struct Host<'a> {
    pub preview: Option<&'a Value>,
    pub preview_wait_ms: i64,
    pub pool: &'a PgPool,
    pub scope: ai::Agent<'a>,
    pub deadline: Option<DateTime<Utc>>,
    pub byte_limit: usize,
}

#[async_trait::async_trait]
impl Runtime for Host<'_> {
    fn preview(&self) -> Option<&Value> {
        self.preview
    }
    fn preview_wait_ms(&self) -> i64 {
        self.preview_wait_ms
    }
    async fn review(
        &self,
        ordinal: usize,
        request: Value,
    ) -> Result<wormation_ai::ToolDecision, String> {
        self.scope
            .review(self.pool, ordinal as i32, request, self.deadline)
            .await
            .map_err(database)
    }
    async fn skill(
        &self,
        binding: &wormation_ai::SkillBinding,
        body: bool,
    ) -> Result<Value, String> {
        if let Some(preview) = self.preview
            && let Some(skill) = preview["drafts"].get(&binding.id)
        {
            let mut skill = skill.clone();
            if !body {
                skill
                    .as_object_mut()
                    .ok_or("invalid draft snapshot")?
                    .remove("instructions");
            }
            return Ok(skill);
        }
        wormation_db::agent_skills::resolve(self.pool, self.scope.tenant, binding, body)
            .await
            .map_err(|_| "skill revision unavailable or tool bindings do not match".into())
    }

    async fn reserve_remote(&self, item: usize, ordinal: usize) -> Result<(), String> {
        self.scope
            .reserve_remote(self.pool, item as i32, ordinal as i32)
            .await
            .map_err(|_| "could not reserve remote tool; reconcile before retrying".into())
    }
    async fn steps(&self, item: usize) -> Result<Vec<Step>, String> {
        self.scope
            .steps(self.pool, item as i32)
            .await
            .map_err(database)
    }

    async fn append_step(&self, item: usize, ordinal: usize, step: &Step) -> Result<(), String> {
        let recorded = self
            .scope
            .append(self.pool, item as i32, ordinal as i32, step)
            .await
            .map_err(database)?;
        if let Some(usage) = step.usage.as_ref().filter(|_| recorded) {
            wormation_observability::metrics::ai_usage(usage.input_tokens, usage.output_tokens);
        }
        Ok(())
    }

    async fn check_budget(&self) -> Result<(), String> {
        match ai::budget_error(self.pool, self.scope.tenant)
            .await
            .map_err(database)?
        {
            Some(error) => Err(error.into()),
            None => Ok(()),
        }
    }

    async fn memory(&self, session: &str) -> Result<Vec<Message>, String> {
        self.scope
            .memory(self.pool, session)
            .await
            .map_err(database)
    }

    async fn remember(
        &self,
        session: &str,
        item: usize,
        messages: &[Message],
    ) -> Result<(), String> {
        self.scope
            .remember(self.pool, session, item as i32, messages)
            .await
            .map_err(database)
    }

    async fn flow_tool(&self, flow: &str, name: &str) -> Result<Tool, String> {
        let id = flow.parse().map_err(|_| "invalid sub-flow ID")?;
        let row = flows::get(self.pool, self.scope.tenant, id)
            .await
            .map_err(database)?
            .ok_or("sub-flow is unavailable")?;
        let node = row
            .definition
            .0
            .nodes
            .iter()
            .find(|node| node.kind == subflow::KIND)
            .ok_or("target needs a Sub-flow trigger")?;
        let contract = subflow::Trigger::parse(&node.config).map_err(|error| error.to_string())?;
        Ok(Tool {
            name: name.into(),
            description: if contract.description.is_empty() {
                row.name
            } else {
                contract.description
            },
            schema: serde_json::to_value(contract.input_schema)
                .map_err(|_| "cannot encode the sub-flow schema")?,
        })
    }

    async fn call_flow(
        &self,
        flow: &str,
        item: usize,
        ordinal: usize,
        input: Value,
        deadline: DateTime<Utc>,
    ) -> Result<FlowToolResult, String> {
        let flow = flow.parse().map_err(|_| "invalid sub-flow ID")?;
        let key = format!("{}:agent:{item}:{ordinal}", self.scope.node);
        let result = subflows::dispatch(
            self.pool,
            subflows::Call {
                claim: self.scope.claim,
                tenant: self.scope.tenant,
                node: self.scope.node,
                key: &key,
                attempt: self.scope.attempt,
                target: &wormation_triggers::subflow::Target::Flow(flow),
                inputs: &[input],
                wait: true,
                deadline: Some(
                    self.deadline
                        .map_or(deadline, |node_deadline| node_deadline.min(deadline)),
                ),
                byte_limit: self.byte_limit,
            },
        )
        .await
        .map_err(|error| match error {
            subflows::Error::Database(error) => database(error),
            error => error.to_string(),
        })?;
        match result {
            subflows::Dispatch::Waiting => Ok(FlowToolResult::Waiting),
            subflows::Dispatch::Items(items) => Ok(FlowToolResult::Output(items)),
            subflows::Dispatch::ChildIds(_) => Err("expected sub-flow output".into()),
        }
    }

    async fn upsert_vectors(
        &self,
        collection: &str,
        vectors: Vec<VectorInput>,
    ) -> Result<(), String> {
        ai::upsert_vectors(self.pool, self.scope, collection, &vectors)
            .await
            .map_err(database)
    }

    async fn replace_documents(
        &self,
        collection: &str,
        documents: Vec<wormation_ai::DocumentVectors>,
    ) -> Result<(), String> {
        ai::replace_documents(self.pool, self.scope, collection, &documents)
            .await
            .map_err(database)
    }

    async fn find_vectors(
        &self,
        collection: &str,
        embedding: &[f32],
        filter: &Value,
        limit: u32,
    ) -> Result<Vec<VectorMatch>, String> {
        ai::find_vectors(
            self.pool,
            self.scope.tenant,
            collection,
            embedding,
            filter,
            limit,
        )
        .await
        .map_err(database)
    }
}

fn database(error: DbError) -> String {
    if matches!(error, DbError::VectorIdConflict | DbError::UncertainTool) {
        return error.to_string();
    }
    tracing::error!(%error, "AI storage request failed");
    if let DbError::Sqlx(sqlx::Error::Database(error)) = &error
        && error.code().as_deref() == Some("42704")
    {
        return "the Vector Store requires the pgvector extension in PostgreSQL".into();
    }
    "AI storage request failed".into()
}
