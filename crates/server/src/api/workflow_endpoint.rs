use chrono::{DateTime, TimeDelta, Utc};
use tonic::{Request, Response, Status};
use wormation_app::mcp_workflows as app;
use wormation_auth::{api_tokens::generate_workflow_token, token_hash};
use wormation_db::{
    Uuid,
    mcp_workflows::{self as store, Endpoint, Identity, IssueToken, Publish, Token, Tool},
};

use super::{
    app_err, db_err, parse_id,
    pb::{self, workflow_endpoint_service_server::WorkflowEndpointService},
};
use crate::{AppState, auth};

const PAGE_SIZE: usize = 20;

pub struct WorkflowEndpointApi(pub AppState);

fn cursor(value: &str) -> Result<Option<Uuid>, Status> {
    (!value.is_empty()).then(|| parse_id(value)).transpose()
}

fn page<T>(mut rows: Vec<T>, id: impl Fn(&T) -> Uuid) -> (Vec<T>, String) {
    let has_more = rows.len() > PAGE_SIZE;
    rows.truncate(PAGE_SIZE);
    let next = if has_more {
        rows.last()
            .map(id)
            .map(|id| id.to_string())
            .unwrap_or_default()
    } else {
        String::new()
    };
    (rows, next)
}

fn parse_tool(row: pb::WorkflowEndpointTool) -> Result<Tool, Status> {
    let input_schema = serde_json::from_str(&row.input_schema_json)
        .map_err(|_| Status::invalid_argument("invalid tool input schema JSON"))?;
    Ok(Tool {
        name: row.name,
        description: row.description,
        input_schema,
        flow: parse_id(&row.flow_id)?,
        flow_version: row.flow_version,
        trigger_node: row.trigger_node,
        result_node: row.result_node,
        result_port: row.result_port,
    })
}

fn token_pb(row: Token) -> pb::WorkflowEndpointToken {
    pb::WorkflowEndpointToken {
        id: row.id.to_string(),
        name: row.name,
        created_at: row.created_at.to_rfc3339(),
        expires_at: row.expires_at.to_rfc3339(),
        revoked_at: row
            .revoked_at
            .map(|time| time.to_rfc3339())
            .unwrap_or_default(),
    }
}

impl WorkflowEndpointApi {
    fn endpoint_pb(&self, tenant: Uuid, row: Endpoint) -> pb::WorkflowEndpoint {
        let path = format!("/mcp/workflows/{tenant}/{}", row.id);
        let url = self
            .0
            .public_url
            .as_ref()
            .and_then(|base| base.join(&path).ok())
            .map(String::from)
            .unwrap_or(path);
        pb::WorkflowEndpoint {
            id: row.id.to_string(),
            name: row.name,
            revision: row.revision,
            published: row.published,
            updated_at: row.updated_at.to_rfc3339(),
            url,
            tools: row
                .tools
                .0
                .into_iter()
                .map(|tool| pb::WorkflowEndpointTool {
                    name: tool.name,
                    description: tool.description,
                    input_schema_json: tool.input_schema.to_string(),
                    flow_id: tool.flow.to_string(),
                    flow_version: tool.flow_version,
                    trigger_node: tool.trigger_node,
                    result_node: tool.result_node,
                    result_port: tool.result_port,
                })
                .collect(),
        }
    }
}

#[tonic::async_trait]
impl WorkflowEndpointService for WorkflowEndpointApi {
    async fn inspect_workflow_endpoint_target(
        &self,
        req: Request<pb::InspectWorkflowEndpointTargetRequest>,
    ) -> Result<Response<pb::InspectWorkflowEndpointTargetResponse>, Status> {
        let tenant = auth::tenant(&req)?;
        let req = req.into_inner();
        let mut tx = self
            .0
            .pool
            .begin()
            .await
            .map_err(wormation_db::DbError::from)
            .map_err(db_err)?;
        let definition =
            store::published_definition(&mut tx, tenant, parse_id(&req.flow_id)?, req.flow_version)
                .await
                .map_err(db_err)?
                .ok_or_else(|| {
                    Status::failed_precondition(
                        "flow must be enabled and use its current published version",
                    )
                })?;
        tx.commit()
            .await
            .map_err(wormation_db::DbError::from)
            .map_err(db_err)?;
        let registry = self.0.tenant_nodes(tenant, None).await?;
        let mut response = pb::InspectWorkflowEndpointTargetResponse::default();
        for node in definition.nodes.iter().filter(|node| !node.disabled) {
            let name = if node.name.is_empty() {
                registry
                    .resolve(node)
                    .map(|node| node.descriptor().display_name.into_owned())
                    .unwrap_or_else(|| node.id.clone())
            } else {
                node.name.clone()
            };
            let item = pb::WorkflowEndpointTargetNode {
                id: node.id.clone(),
                name,
                ports: app::result_ports(&registry, &definition, node),
            };
            if node.kind == "trigger.start" {
                response.triggers.push(item);
            } else if !item.ports.is_empty() {
                response.results.push(item);
            }
        }
        Ok(Response::new(response))
    }

    async fn list_workflow_endpoints(
        &self,
        req: Request<pb::ListWorkflowEndpointsRequest>,
    ) -> Result<Response<pb::ListWorkflowEndpointsResponse>, Status> {
        let tenant = auth::tenant(&req)?;
        let rows = store::list(
            &self.0.pool,
            tenant,
            cursor(&req.get_ref().cursor)?,
            PAGE_SIZE as i64 + 1,
        )
        .await
        .map_err(db_err)?;
        let (rows, next_cursor) = page(rows, |row| row.id);
        Ok(Response::new(pb::ListWorkflowEndpointsResponse {
            endpoints: rows
                .into_iter()
                .map(|row| self.endpoint_pb(tenant, row))
                .collect(),
            next_cursor,
        }))
    }

    async fn publish_workflow_endpoint(
        &self,
        req: Request<pb::PublishWorkflowEndpointRequest>,
    ) -> Result<Response<pb::PublishWorkflowEndpointResponse>, Status> {
        let tenant = auth::tenant(&req)?;
        let actor = auth::session_user(&req)?;
        let req = req.into_inner();
        let existing = cursor(&req.id)?.map(|id| (id, req.expected_revision));
        let tools = req
            .tools
            .into_iter()
            .map(parse_tool)
            .collect::<Result<Vec<_>, _>>()?;
        let registry = self.0.tenant_nodes(tenant, None).await?;
        let row = app::publish(
            &self.0.pool,
            &registry,
            Publish {
                tenant,
                actor: Some(actor),
                existing,
                name: &req.name,
                tools: &tools,
            },
        )
        .await
        .map_err(app_err)?;
        Ok(Response::new(pb::PublishWorkflowEndpointResponse {
            endpoint: Some(self.endpoint_pb(tenant, row)),
        }))
    }

    async fn unpublish_workflow_endpoint(
        &self,
        req: Request<pb::UnpublishWorkflowEndpointRequest>,
    ) -> Result<Response<pb::UnpublishWorkflowEndpointResponse>, Status> {
        let tenant = auth::tenant(&req)?;
        let actor = auth::session_user(&req)?;
        let req = req.into_inner();
        let row = store::unpublish(
            &self.0.pool,
            tenant,
            Some(actor),
            parse_id(&req.id)?,
            req.expected_revision,
        )
        .await
        .map_err(db_err)?
        .ok_or_else(|| {
            Status::failed_precondition("endpoint is unpublished or its revision changed")
        })?;
        Ok(Response::new(pb::UnpublishWorkflowEndpointResponse {
            endpoint: Some(self.endpoint_pb(tenant, row)),
        }))
    }

    async fn list_workflow_endpoint_tokens(
        &self,
        req: Request<pb::ListWorkflowEndpointTokensRequest>,
    ) -> Result<Response<pb::ListWorkflowEndpointTokensResponse>, Status> {
        let tenant = auth::tenant(&req)?;
        let req = req.into_inner();
        let rows = store::tokens(
            &self.0.pool,
            tenant,
            parse_id(&req.endpoint_id)?,
            cursor(&req.cursor)?,
            PAGE_SIZE as i64 + 1,
        )
        .await
        .map_err(db_err)?;
        let (rows, next_cursor) = page(rows, |row| row.id);
        Ok(Response::new(pb::ListWorkflowEndpointTokensResponse {
            tokens: rows.into_iter().map(token_pb).collect(),
            next_cursor,
        }))
    }

    async fn issue_workflow_endpoint_token(
        &self,
        req: Request<pb::IssueWorkflowEndpointTokenRequest>,
    ) -> Result<Response<pb::IssueWorkflowEndpointTokenResponse>, Status> {
        let tenant = auth::tenant(&req)?;
        let actor = auth::session_user(&req)?;
        let req = req.into_inner();
        let now = Utc::now();
        let expires_at = if req.expires_at.is_empty() {
            now + TimeDelta::days(30)
        } else {
            req.expires_at
                .parse::<DateTime<Utc>>()
                .map_err(|_| Status::invalid_argument("invalid token expiry"))?
        };
        let name = req.name.trim();
        if name.is_empty()
            || name.chars().count() > 120
            || expires_at <= now
            || expires_at > now + TimeDelta::days(365)
        {
            return Err(Status::invalid_argument(
                "provide a token name and an expiry within the next year",
            ));
        }
        let token = generate_workflow_token();
        let record = store::issue_token(
            &self.0.pool,
            IssueToken {
                tenant,
                endpoint: parse_id(&req.endpoint_id)?,
                actor,
                name,
                hash: &token_hash(&token),
                expires_at,
            },
        )
        .await
        .map_err(db_err)?
        .ok_or_else(|| Status::not_found("endpoint not found"))?;
        Ok(Response::new(pb::IssueWorkflowEndpointTokenResponse {
            metadata: Some(token_pb(record)),
            token,
        }))
    }

    async fn revoke_workflow_endpoint_token(
        &self,
        req: Request<pb::RevokeWorkflowEndpointTokenRequest>,
    ) -> Result<Response<pb::RevokeWorkflowEndpointTokenResponse>, Status> {
        let tenant = auth::tenant(&req)?;
        let actor = auth::session_user(&req)?;
        let req = req.into_inner();
        let identity = Identity {
            tenant,
            endpoint: parse_id(&req.endpoint_id)?,
            token: parse_id(&req.token_id)?,
        };
        if !store::revoke_token(&self.0.pool, identity, actor)
            .await
            .map_err(db_err)?
        {
            return Err(Status::not_found("active token not found"));
        }
        Ok(Response::new(pb::RevokeWorkflowEndpointTokenResponse {}))
    }
}
