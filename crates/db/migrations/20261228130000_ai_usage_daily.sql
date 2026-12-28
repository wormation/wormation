LOCK TABLE tenants IN SHARE ROW EXCLUSIVE MODE;

-- IDs are historical dimensions. Deleting a flow or credential must not erase usage.
CREATE TABLE ai_usage_daily (
    tenant_id uuid NOT NULL REFERENCES tenants(id) ON DELETE CASCADE,
    day date NOT NULL,
    provider text NOT NULL,
    model text NOT NULL,
    credential_id uuid NOT NULL,
    source text NOT NULL CHECK (source IN ('published','draft','preview','assistant')),
    flow_id uuid,
    requests bigint NOT NULL,
    priced bigint NOT NULL,
    input_tokens numeric NOT NULL,
    output_tokens numeric NOT NULL,
    cost_micros numeric NOT NULL,
    last_used timestamptz NOT NULL,
    UNIQUE NULLS NOT DISTINCT (tenant_id, day, provider, model, credential_id, source, flow_id)
) PARTITION BY LIST (tenant_id);

CREATE TRIGGER check_recovery_gate BEFORE INSERT OR UPDATE OR DELETE ON ai_usage_daily
    FOR EACH ROW EXECUTE FUNCTION check_recovery_gate();

DO $$
DECLARE part record;
BEGIN
    FOR part IN
        SELECT n.nspname AS tenant_schema, pg_get_expr(c.relpartbound, c.oid) AS bounds
        FROM pg_inherits i JOIN pg_class c ON c.oid=i.inhrelid
        JOIN pg_namespace n ON n.oid=c.relnamespace
        WHERE i.inhparent='ai_usage_monthly'::regclass
    LOOP
        EXECUTE format('CREATE TABLE %I.ai_usage_daily PARTITION OF ai_usage_daily %s',
                       part.tenant_schema, part.bounds);
    END LOOP;
END
$$;

-- Old workers still upsert monthly amounts, even for zero-token responses.
ALTER TABLE ai_usage_monthly
    ADD COLUMN detail_since timestamptz,
    ADD COLUMN detail_requests bigint NOT NULL DEFAULT 0,
    ADD COLUMN detail_gap boolean NOT NULL DEFAULT true;

CREATE FUNCTION mark_ai_detail_gap() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.detail_requests = OLD.detail_requests THEN NEW.detail_gap := true; END IF;
    RETURN NEW;
END
$$;
CREATE TRIGGER detect_legacy_ai_write BEFORE UPDATE ON ai_usage_monthly
    FOR EACH ROW EXECUTE FUNCTION mark_ai_detail_gap();

-- Called only from a successfully fenced node/step or assistant completion.
CREATE FUNCTION record_ai_totals(t uuid, f uuid, origin text, cred uuid, family text,
    requested text, calls bigint, known bigint, tokens_in bigint, tokens_out bigint, cost bigint)
RETURNS boolean LANGUAGE plpgsql AS $$
DECLARE
    d date := (now() AT TIME ZONE 'UTC')::date;
BEGIN
    INSERT INTO ai_usage_monthly AS m
        (tenant_id,month,input_tokens,output_tokens,cost_micros,detail_since,detail_requests,detail_gap)
    VALUES (t,date_trunc('month',d)::date,tokens_in,tokens_out,coalesce(cost,0),
            CASE WHEN calls > 0 THEN now() END,calls,calls=0)
    ON CONFLICT (tenant_id,month) DO UPDATE SET
        input_tokens=m.input_tokens+excluded.input_tokens,
        output_tokens=m.output_tokens+excluded.output_tokens,
        cost_micros=m.cost_micros+excluded.cost_micros,
        detail_since=least(m.detail_since,excluded.detail_since),
        detail_requests=m.detail_requests+excluded.detail_requests;
    IF calls > 0 THEN
        INSERT INTO ai_usage_daily AS a
        VALUES(t,d,family,requested,cred,origin,f,calls,known,tokens_in,tokens_out,coalesce(cost,0),now())
        ON CONFLICT (tenant_id,day,provider,model,credential_id,source,flow_id) DO UPDATE SET
            requests=a.requests+excluded.requests, priced=a.priced+excluded.priced,
            input_tokens=a.input_tokens+excluded.input_tokens, output_tokens=a.output_tokens+excluded.output_tokens,
            cost_micros=a.cost_micros+excluded.cost_micros, last_used=greatest(a.last_used,excluded.last_used);
    END IF;
    RETURN true;
END
$$;
