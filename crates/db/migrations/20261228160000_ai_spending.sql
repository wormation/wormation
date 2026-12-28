LOCK TABLE tenants IN SHARE ROW EXCLUSIVE MODE;
ALTER TABLE tenant_settings ADD COLUMN ai_usd_limit_micros bigint CHECK (ai_usd_limit_micros >= 0);

-- Existing cost_micros includes estimates and some reported prices. Leave
-- old amounts in the total without attributing them to either source.
ALTER TABLE ai_usage_monthly
    ADD COLUMN tracked_requests bigint NOT NULL DEFAULT 0,
    ADD COLUMN reported bigint NOT NULL DEFAULT 0,
    ADD COLUMN estimated bigint NOT NULL DEFAULT 0,
    ADD COLUMN reported_micros numeric NOT NULL DEFAULT 0,
    ADD COLUMN estimated_micros numeric NOT NULL DEFAULT 0;
ALTER TABLE ai_usage_daily
    ADD COLUMN reported bigint NOT NULL DEFAULT 0,
    ADD COLUMN estimated bigint NOT NULL DEFAULT 0,
    ADD COLUMN reported_micros numeric NOT NULL DEFAULT 0,
    ADD COLUMN estimated_micros numeric NOT NULL DEFAULT 0;

CREATE FUNCTION record_ai_totals(t uuid, f uuid, origin text, cred uuid, family text,
    requested text, calls bigint, known bigint, tokens_in bigint, tokens_out bigint, cost bigint,
    provider_calls bigint, provider_cost bigint)
RETURNS boolean LANGUAGE plpgsql AS $$
DECLARE
    d date := (now() AT TIME ZONE 'UTC')::date;
    tracked bigint := CASE WHEN provider_calls IS NULL THEN 0 ELSE calls END;
    estimates bigint := coalesce(known - provider_calls, 0);
    estimate_cost bigint := coalesce(cost - provider_cost, 0);
BEGIN
    INSERT INTO ai_usage_monthly AS m
        (tenant_id,month,input_tokens,output_tokens,cost_micros,detail_since,detail_requests,detail_gap,
         tracked_requests,reported,estimated,reported_micros,estimated_micros)
    VALUES (t,date_trunc('month',d)::date,tokens_in,tokens_out,coalesce(cost,0),
            CASE WHEN calls > 0 THEN now() END,calls,calls=0,
            tracked,coalesce(provider_calls,0),estimates,coalesce(provider_cost,0),estimate_cost)
    ON CONFLICT (tenant_id,month) DO UPDATE SET
        input_tokens=m.input_tokens+excluded.input_tokens,
        output_tokens=m.output_tokens+excluded.output_tokens,
        cost_micros=m.cost_micros+excluded.cost_micros,
        detail_since=least(m.detail_since,excluded.detail_since),
        detail_requests=m.detail_requests+excluded.detail_requests,
        tracked_requests=m.tracked_requests+excluded.tracked_requests,
        reported=m.reported+excluded.reported, estimated=m.estimated+excluded.estimated,
        reported_micros=m.reported_micros+excluded.reported_micros,
        estimated_micros=m.estimated_micros+excluded.estimated_micros;
    IF calls > 0 THEN
        INSERT INTO ai_usage_daily AS a
            (tenant_id,day,provider,model,credential_id,source,flow_id,requests,priced,
             input_tokens,output_tokens,cost_micros,last_used,reported,estimated,reported_micros,estimated_micros)
        VALUES(t,d,family,requested,cred,origin,f,calls,known,tokens_in,tokens_out,coalesce(cost,0),now(),
               coalesce(provider_calls,0),estimates,coalesce(provider_cost,0),estimate_cost)
        ON CONFLICT (tenant_id,day,provider,model,credential_id,source,flow_id) DO UPDATE SET
            requests=a.requests+excluded.requests, priced=a.priced+excluded.priced,
            input_tokens=a.input_tokens+excluded.input_tokens, output_tokens=a.output_tokens+excluded.output_tokens,
            cost_micros=a.cost_micros+excluded.cost_micros, last_used=greatest(a.last_used,excluded.last_used),
            reported=a.reported+excluded.reported, estimated=a.estimated+excluded.estimated,
            reported_micros=a.reported_micros+excluded.reported_micros,
            estimated_micros=a.estimated_micros+excluded.estimated_micros;
    END IF;
    RETURN true;
END
$$;

-- Workers from 471 still contribute to priced and cost_micros during rollout.
CREATE OR REPLACE FUNCTION record_ai_totals(t uuid, f uuid, origin text, cred uuid, family text,
    requested text, calls bigint, known bigint, tokens_in bigint, tokens_out bigint, cost bigint)
RETURNS boolean LANGUAGE sql AS $$
    SELECT record_ai_totals(t,f,origin,cred,family,requested,calls,known,tokens_in,tokens_out,cost,NULL,NULL);
$$;
