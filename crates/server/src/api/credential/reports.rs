use super::{CredentialApi, Status, Uuid, app_err, pb};
pub(super) use wormation_app::ai_reports::View;
use wormation_app::ai_reports::{self, Overview, Page, Query, Totals};

impl CredentialApi {
    pub(super) async fn report(
        &self,
        tenant: Uuid,
        view: View,
        query: Option<pb::AiReportQuery>,
    ) -> Result<pb::AiReportPage, Status> {
        let q = query.unwrap_or_default();
        let query = Query {
            start: q.start,
            end: q.end,
            provider: q.provider,
            model: q.model,
            credential_id: q.credential_id,
            flow_id: q.flow_id,
            source: q.source,
            search: q.search,
            lifecycle: q.lifecycle,
            state: q.state,
            group_by: q.group_by,
            sort: q.sort,
            offset: q.offset,
            limit: q.limit,
            archived: q.archived,
        };
        let report = ai_reports::read(&self.state.pool, tenant, view, query)
            .await
            .map_err(app_err)?;
        Ok(page(report.activity))
    }
}

fn totals(t: Totals) -> pb::AiReportTotals {
    pb::AiReportTotals {
        requests: t.requests,
        priced: t.priced,
        reported: t.reported,
        estimated: t.estimated,
        reported_micros: t.reported_micros.to_string(),
        estimated_micros: t.estimated_micros.to_string(),
        input_tokens: t.input_tokens.to_string(),
        output_tokens: t.output_tokens.to_string(),
        cost_micros: t.cost_micros.to_string(),
        last_used: t.last_used,
    }
}

fn page(p: Page) -> pb::AiReportPage {
    pb::AiReportPage {
        totals: Some(totals(p.totals)),
        count: p.count,
        partial: p.partial,
        unavailable: p.unavailable,
        coverage_start: p.coverage_start,
        rows: p
            .rows
            .into_iter()
            .map(|r| pb::AiReportRow {
                provider: r.provider,
                model: r.model,
                credential_id: r.credential_id,
                credential_name: r.credential_name,
                credential_type: r.credential_type,
                flow_id: r.flow_id,
                flow_name: r.flow_name,
                source: r.source,
                day: r.day,
                totals: Some(totals(r.totals)),
                flows: r.flows,
                node_id: r.node_id,
                node_name: r.node_name,
                origin: r.origin,
                draft: r.draft,
                published: r.published,
                disabled: r.disabled,
                inactive: r.inactive,
                archived: r.archived,
                package: r.package,
                history_only: r.history_only,
                unresolved: r.unresolved,
                notice: r.notice.map(|n| pb::AiModelNotice {
                    status: n.status.into(),
                    announced: n.announced.into(),
                    shutdown: n.shutdown.into(),
                    replacement: n.replacement.into(),
                    url: n.url.into(),
                    reviewed: n.reviewed.into(),
                }),
            })
            .collect(),
    }
}

pub(super) fn overview(o: Overview) -> pb::GetAiOverviewResponse {
    pb::GetAiOverviewResponse {
        activity: Some(page(o.activity)),
        models: o.models,
        credentials: o.credentials,
        used_credentials: o.used_credentials,
        flows: o.flows,
        skills: o.skills,
        servers: o.servers,
        assistant_model: o.assistant_model,
        warnings: o.warnings,
        affected_flows: o.affected_flows,
        unresolved: o.unresolved,
        budget: o.budget,
        usd_limit_micros: o.usd_limit_micros,
        month: o.month.map(month),
    }
}

pub(super) fn month(m: wormation_app::ai_usage::Month) -> pb::AiUsageMonth {
    pb::AiUsageMonth {
        month: m.month,
        input_tokens: m.input_tokens,
        output_tokens: m.output_tokens,
        cost_micros: m.cost_micros,
        reported: m.reported,
        estimated: m.estimated,
        reported_micros: m.reported_micros,
        estimated_micros: m.estimated_micros,
        tracked_requests: m.tracked_requests,
        incomplete_sources: m.incomplete_sources,
    }
}
