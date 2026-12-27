use std::collections::HashMap;

use tonic::{Code, Request};
use tonic_health::pb::{
    HealthCheckRequest, health_check_response::ServingStatus, health_client::HealthClient,
};
use uuid::Uuid;
use wormation_api_proto::{
    self as pb, auth_service_client::AuthServiceClient, flow_service_client::FlowServiceClient,
    run_service_client::RunServiceClient, search_service_client::SearchServiceClient,
    team_service_client::TeamServiceClient,
};
use zeroize::Zeroizing;

use crate::{
    Failure, Result,
    args::{self, Args, Command, Flow, Run, Tenant, User},
    http::{Http, Origin, status_message},
    report::{self, Output, some},
};

fn authorized<T>(message: T, token: &str) -> Result<Request<T>> {
    let mut request = Request::new(message);
    if token.is_empty() || token.bytes().any(|byte| !byte.is_ascii_graphic()) {
        return Err(Failure::Input("invalid bearer token"));
    }
    let mut value = Zeroizing::new(format!("Bearer {token}"))
        .parse::<tonic::metadata::AsciiMetadataValue>()
        .map_err(|_| Failure::Input("invalid bearer token"))?;
    value.set_sensitive(true);
    request.metadata_mut().insert("authorization", value);
    request
        .metadata_mut()
        .insert("x-wormation-node-versions", "1".parse().unwrap());
    Ok(request)
}

pub async fn doctor(http: &Http, probe: Option<&Origin>) -> Output {
    async fn health(http: &Http) -> std::result::Result<(), &'static str> {
        let response = HealthClient::new(http.grpc())
            .check(HealthCheckRequest {
                service: "wormation.v1.FlowService".into(),
            })
            .await
            .map_err(|status| status_message(status.code()))?
            .into_inner();
        if response.status() != ServingStatus::Serving {
            return Err("FlowService is not serving");
        }
        Ok(())
    }
    async fn probe_check(
        http: &Http,
        probe: Option<&Origin>,
        path: &str,
        body: &[u8],
    ) -> report::Check {
        let Some(probe) = probe else {
            return report::Check::not_checked();
        };
        report::Check::from(http.probe(probe, path, body).await.map_err(
            |error| match error.code() {
                Code::DataLoss => "unexpected HTTP response; check the explicit backend origin",
                Code::Unavailable if path == "/readyz" => "readiness endpoint unavailable",
                code => status_message(code),
            },
        ))
    }
    let (grpc, liveness, readiness) = tokio::join!(
        health(http),
        probe_check(http, probe, "/healthz", b"ok"),
        probe_check(http, probe, "/readyz", b""),
    );
    Output::Doctor(report::Doctor {
        grpc_web: report::Check::from(grpc),
        liveness,
        readiness,
    })
}

async fn identity(http: &Http, token: &str) -> Result<pb::User> {
    AuthServiceClient::new(http.grpc())
        .get_current_user(authorized(pb::GetCurrentUserRequest {}, token)?)
        .await?
        .into_inner()
        .user
        .ok_or(Failure::Request("the server did not return an identity"))
}

fn tenant_id(user: &pb::User) -> Result<Uuid> {
    user.tenant_id
        .parse()
        .map_err(|_| Failure::Request("the server returned an invalid tenant UUID"))
}

pub fn require_tenant(actual: Uuid, expected: Option<Uuid>) -> Result<()> {
    if let Some(expected) = expected
        && expected != actual
    {
        Err(Failure::TenantMismatch { expected, actual })
    } else {
        Ok(())
    }
}

pub async fn read(
    http: &Http,
    token: &str,
    expected: Option<Uuid>,
    command: &Command,
    list: Option<pb::ListExecutionsRequest>,
) -> Result<Output> {
    let who = if expected.is_some() || matches!(command, Command::Whoami) {
        let user = identity(http, token).await?;
        require_tenant(tenant_id(&user)?, expected)?;
        Some(user)
    } else {
        None
    };
    match command {
        Command::Whoami => {
            let user = who.expect("whoami loaded the identity");
            Ok(Output::Identity(report::Identity {
                tenant_id: user.tenant_id,
                user_id: some(user.id),
                email: some(user.email),
                display_name: some(user.display_name),
                role: some(user.role),
                installation_admin: user.super_admin,
            }))
        }
        Command::Flow {
            command: Flow::Find { query },
        } => find(http, token, query, expected).await,
        Command::Flow {
            command: Flow::Health { limit, after },
        } => fleet(http, token, *limit, *after).await,
        Command::Run {
            command: Run::List(_),
        } => {
            executions(
                http,
                token,
                list.expect("run list arguments were validated"),
            )
            .await
        }
        Command::Run {
            command:
                Run::Inspect {
                    run_id,
                    show_errors,
                },
        } => inspect(http, token, *run_id, *show_errors).await,
        _ => unreachable!("read accepts only token commands"),
    }
}

async fn find(http: &Http, token: &str, query: &str, expected: Option<Uuid>) -> Result<Output> {
    // Tenant search deliberately returns an empty group when this kind is
    // hidden by scopes. Use a lightweight flows:read RPC to distinguish
    // insufficient scope from a legitimate empty search without changing the API.
    FlowServiceClient::new(http.grpc())
        .list_expression_functions(authorized(pb::ListExpressionFunctionsRequest {}, token)?)
        .await?;
    let response = SearchServiceClient::new(http.grpc())
        .search_tenant(authorized(
            pb::SearchTenantRequest {
                query: query.into(),
                kind: pb::SearchKind::Flow.into(),
                expected_tenant_id: expected.map(|id| id.to_string()).unwrap_or_default(),
            },
            token,
        )?)
        .await?
        .into_inner();
    let group = response
        .groups
        .into_iter()
        .find(|group| group.kind == i32::from(pb::SearchKind::Flow));
    let (flows, has_more) = group.map_or_else(
        || (Vec::new(), false),
        |group| {
            let has_more = group.has_more || group.results.len() > 20;
            let flows = group
                .results
                .into_iter()
                .take(20)
                .map(|flow| report::FoundFlow {
                    id: flow.id,
                    name: flow.name,
                    folder_path: flow.folder_path,
                })
                .collect();
            (flows, has_more)
        },
    );
    Ok(Output::FoundFlows(report::FoundFlows { flows, has_more }))
}

async fn fleet(http: &Http, token: &str, limit: u32, after: Option<Uuid>) -> Result<Output> {
    let response = FlowServiceClient::new(http.grpc())
        .list_published_fleet(authorized(
            pb::ListPublishedFleetRequest {
                after_flow_id: after.map(|id| id.to_string()).unwrap_or_default(),
                limit,
                ..Default::default()
            },
            token,
        )?)
        .await?
        .into_inner();
    Ok(Output::Fleet(report::Fleet {
        flows: response
            .flows
            .into_iter()
            .map(|flow| report::PublishedFlow {
                id: flow.id,
                name: flow.name,
                active: flow.active,
                version: flow.version,
                last_run_status: flow.last_run.and_then(|run| some(run.status)),
                trigger_issues: flow.trigger_issues,
                dependency_issues: flow.dependency_issues,
            })
            .collect(),
        next_after: some(response.next_after_flow_id),
    }))
}

async fn executions(http: &Http, token: &str, input: pb::ListExecutionsRequest) -> Result<Output> {
    let response = RunServiceClient::new(http.grpc())
        .list_executions(authorized(input, token)?)
        .await?
        .into_inner();
    Ok(Output::Executions(report::Executions {
        from: response.from,
        to: response.to,
        next_cursor: some(response.next_cursor),
        executions: response
            .executions
            .into_iter()
            .map(|run| report::Execution {
                id: run.id,
                flow_id: run.flow_id,
                flow_name: run.flow_name,
                status: run.status,
                source: run.source,
                created_at: run.created_at,
                elapsed_seconds: run.elapsed_seconds,
                trigger_node_id: some(run.trigger_node_id),
                trigger_node_name: some(run.trigger_node_name),
                trigger_node_type: some(run.trigger_node_type),
                retry: run.retry,
            })
            .collect(),
    }))
}

async fn inspect(http: &Http, token: &str, id: Uuid, show_errors: bool) -> Result<Output> {
    let response = RunServiceClient::new(http.grpc())
        .get_run(authorized(
            pb::GetRunRequest {
                run_id: id.to_string(),
            },
            token,
        )?)
        .await?
        .into_inner();
    inspect_output(response, show_errors)
}

fn inspect_output(response: pb::GetRunResponse, show_errors: bool) -> Result<Output> {
    let state = response
        .state
        .ok_or(Failure::Request("the server did not return run state"))?;
    let run = state
        .run
        .ok_or(Failure::Request("the server did not return a run summary"))?;
    let node_details_available = response.definition.is_some();
    let names: HashMap<_, _> = response
        .definition
        .into_iter()
        .flat_map(|flow| flow.nodes)
        .filter_map(|node| some(node.name).map(|name| (node.id, name)))
        .collect();
    let failed_nodes = state
        .nodes
        .into_iter()
        .filter(|node| node.status == "failed")
        .map(|node| report::FailedNode {
            name: names.get(&node.node_id).cloned(),
            id: node.node_id,
            started_at: some(node.started_at),
            finished_at: some(node.finished_at),
            attempts: node.attempts,
            error: show_errors.then_some(node.error).and_then(some),
        })
        .collect();
    Ok(Output::Run(report::Run {
        id: run.id,
        flow_id: run.flow_id,
        status: run.status,
        created_at: run.created_at,
        started_at: some(run.started_at),
        finished_at: some(run.finished_at),
        attempts: run.attempts,
        node_details_available,
        failed_nodes,
        error: show_errors.then_some(run.error).and_then(some),
    }))
}

pub async fn login(
    http: &Http,
    email: &str,
    password: Zeroizing<String>,
) -> Result<(Zeroizing<String>, Option<pb::User>)> {
    let response = AuthServiceClient::new(http.grpc())
        .login(pb::LoginRequest {
            email: email.into(),
            password: password.to_string(),
            browser_session: false,
        })
        .await?
        .into_inner();
    if response.token.is_empty() {
        return Err(Failure::Request(
            "local login did not return a bearer session",
        ));
    }
    Ok((Zeroizing::new(response.token), response.user))
}

pub async fn logout(http: &Http, token: &str) -> Result<()> {
    AuthServiceClient::new(http.grpc())
        .logout(authorized(pb::LogoutRequest::default(), token)?)
        .await?;
    Ok(())
}

pub async fn admin(
    http: &Http,
    origin: &Origin,
    token: &str,
    login_user: Option<pb::User>,
    args: &Args,
) -> Result<Output> {
    let mut team = TeamServiceClient::new(http.grpc());
    match &args.command {
        Command::Tenant { command } => {
            if let Some(expected) = args.expect_tenant {
                require_tenant(tenant_id(&identity(http, token).await?)?, Some(expected))?;
            }
            match command {
                Tenant::List { all } => list_tenants(http, token, *all).await,
                Tenant::Create { slug, name } => {
                    let response = team
                        .create_tenant(authorized(
                            pb::CreateTenantRequest {
                                slug: slug.clone(),
                                name: name.clone(),
                                ..Default::default()
                            },
                            token,
                        )?)
                        .await
                        .map_err(|status| {
                            if status.code() == Code::DeadlineExceeded {
                                Failure::CreateTimeout(slug.clone())
                            } else {
                                status.into()
                            }
                        })?
                        .into_inner();
                    Ok(Output::Tenant(report::Tenant {
                        id: response.tenant_id,
                        slug: slug.clone(),
                        name: name.clone(),
                        role: Some("owner".into()),
                        can_switch: None,
                    }))
                }
            }
        }
        Command::User { command, tenant } => {
            let tenant = tenant.expect("admin command arguments were validated before login");
            let initial =
                login_user.ok_or(Failure::Request("local login did not return an identity"))?;
            let id = tenant.to_string();
            if tenant_id(&initial)? != tenant {
                team.switch_tenant(authorized(
                    pb::SwitchTenantRequest {
                        tenant_id: id.clone(),
                    },
                    token,
                )?)
                .await?;
            }
            require_tenant(tenant_id(&identity(http, token).await?)?, Some(tenant))?;
            manage_user(http, origin, token, id, command).await
        }
        _ => unreachable!("admin accepts only tenant and user commands"),
    }
}

async fn list_tenants(http: &Http, token: &str, all: bool) -> Result<Output> {
    let mut team = TeamServiceClient::new(http.grpc());
    let tenants = if all {
        team.list_installation_tenants(authorized(pb::ListInstallationTenantsRequest {}, token)?)
            .await?
            .into_inner()
            .tenants
            .into_iter()
            .map(|tenant| report::Tenant {
                id: tenant.id,
                slug: tenant.slug,
                name: tenant.name,
                role: tenant.role,
                can_switch: Some(tenant.can_switch),
            })
            .collect()
    } else {
        team.list_tenants(authorized(pb::ListTenantsRequest {}, token)?)
            .await?
            .into_inner()
            .tenants
            .into_iter()
            .map(|tenant| report::Tenant {
                id: tenant.id,
                slug: tenant.slug,
                name: tenant.name,
                role: some(tenant.role),
                can_switch: None,
            })
            .collect()
    };
    Ok(Output::Tenants(report::Tenants { tenants }))
}

async fn manage_user(
    http: &Http,
    origin: &Origin,
    token: &str,
    tenant_id: String,
    command: &User,
) -> Result<Output> {
    let mut team = TeamServiceClient::new(http.grpc());
    match command {
        User::List => {
            let members = team
                .list_members(authorized(pb::ListMembersRequest {}, token)?)
                .await?
                .into_inner()
                .members
                .into_iter()
                .map(|member| report::Member {
                    id: member.id,
                    email: member.email,
                    display_name: member.display_name,
                    role: member.role,
                })
                .collect();
            Ok(Output::Members(report::Members { tenant_id, members }))
        }
        User::Invite { email, role } => {
            http.verify_invite_page().await?;
            let response = team
                .invite(authorized(
                    pb::InviteRequest {
                        email: email.clone(),
                        role: role.clone(),
                    },
                    token,
                )?)
                .await?
                .into_inner();
            if response.token.is_empty() {
                return Err(Failure::Request(
                    "the server did not return an invitation token",
                ));
            }
            Ok(Output::Invitation(report::Invitation {
                tenant_id,
                email: email.clone(),
                role: role.clone(),
                invitation_url: origin.invitation(&response.token),
            }))
        }
        User::SetRole { user_id, role } => {
            set_member(http, token, tenant_id, *user_id, Some(*role)).await
        }
        User::Remove { user_id, yes } => {
            if !yes {
                return Err(Failure::Input("provide --yes to remove a membership"));
            }
            set_member(http, token, tenant_id, *user_id, None).await
        }
    }
}

async fn set_member(
    http: &Http,
    token: &str,
    tenant_id: String,
    user: Uuid,
    role: Option<args::Role>,
) -> Result<Output> {
    let user_id = user.to_string();
    let role = role.map(|role| role.as_str().to_owned());
    TeamServiceClient::new(http.grpc())
        .set_member(authorized(
            pb::SetMemberRequest {
                user_id: user_id.clone(),
                role: role.clone().unwrap_or_default(),
            },
            token,
        )?)
        .await?;
    Ok(Output::Membership(report::Membership {
        tenant_id,
        user_id,
        removed: role.is_none(),
        role,
    }))
}
