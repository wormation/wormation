use super::*;
use select::Selection;
use wormation_engine::row_exists::{self, Output as Routing};

/// The second field is false for the version before Row Exists got a filter output.
pub(super) struct Extended(pub Database, pub bool);

impl Extended {
    fn exists_output(&self, config: &Value) -> Result<Routing, String> {
        if self.1 {
            Routing::parse(config)
        } else {
            Routing::parse_legacy(config, &format!("integration.{}", self.0.kind()))
        }
    }
}

fn legacy(config: &Value) -> bool {
    matches!(
        operation(config),
        "query" | "execute" | "select" | "insert" | "upsert"
    )
}

fn is_routine(config: &Value) -> bool {
    matches!(operation(config), "function" | "procedure")
}

fn check_count(value: &Value) -> Result<(), String> {
    if value["count"]
        .as_u64()
        .is_some_and(|n| n <= 9_007_199_254_740_991)
    {
        Ok(())
    } else {
        Err("count exceeds the safe JSON integer range".into())
    }
}

#[test]
fn count_and_nested_envelope_limits() {
    assert!(check_count(&json!({"count":9_007_199_254_740_991_u64})).is_ok());
    assert!(check_count(&json!({"count":9_007_199_254_740_992_u64})).is_err());
    let mut output = Output {
        nested: MAX_ROWS - 1,
        ..Output::default()
    };
    output.push(json!({"out":{},"resultSets":[]})).unwrap();
    assert!(output.push(json!({})).is_err());
    let mut output = Output {
        bytes: MAX_BYTES - 4,
        ..Output::default()
    };
    output.account(&json!({}), 0).unwrap();
    assert!(output.account(&json!({}), 1).is_err());
}

#[async_trait]
impl Node for Extended {
    fn descriptor(&self) -> NodeDescriptor {
        let mut d = self.0.descriptor();
        let schema = &mut d.config_schema;
        if matches!(self.0, Database::Mssql | Database::Oracle) {
            // There is no older SQL format to choose.
            let fields = schema["fields"].as_array_mut().unwrap();
            fields.retain(|field| field["name"] != "sqlVersion");
            for field in fields {
                if let Some(show) = field["showIf"].as_object_mut() {
                    show.remove("sqlVersion");
                }
            }
            for example in schema["examples"].as_array_mut().unwrap() {
                example.as_object_mut().unwrap().remove("sqlVersion");
            }
        }
        for field in schema["fields"].as_array_mut().unwrap() {
            match field["name"].as_str() {
                Some("operation") => {
                    let options = field["options"].as_array_mut().unwrap();
                    let select = options.iter().position(|o| o["value"] == "select").unwrap();
                    options.insert(select + 1, json!({"value":"exists","label":"Row Exists"}));
                    options.extend([
                        json!({"value":"count","label":"Count Rows"}),
                        json!({"value":"function","label":"Execute Function"}),
                        json!({"value":"procedure","label":"Call Procedure"}),
                        json!({"value":"update","label":"Update Rows"}),
                        json!({"value":"delete","label":"Delete Rows"}),
                    ]);
                }
                Some("databaseTarget" | "databaseSelect") => field["showIf"]["operation"]
                    .as_array_mut()
                    .unwrap()
                    .extend(["exists", "count", "update", "delete"].map(Value::from)),
                Some("writeFields") => field["showIf"]["operation"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!("update")),
                Some("keys") if matches!(self.0, Database::Oracle) => {
                    field["description"] = json!(
                        "Choose a unique constraint. Empty text is NULL in Oracle and cannot be a key."
                    );
                }
                _ => {}
            }
        }
        schema["examples"].as_array_mut().unwrap().push(json!({
            "operation":"exists","namespace":self.0.namespace(),
            "relation":"customers","filters":[{"column":"customer_id","operator":"eq","value":"{{ $json.id }}"}]
        }));
        if self.1 {
            schema["examples"].as_array_mut().unwrap().push(json!({
                "operation":"exists","existsOutput":"filter","passWhen":"notExists",
                "namespace":self.0.namespace(),"relation":"customers",
                "filters":[{"column":"customer_id","operator":"eq","value":"{{ $json.id }}"}]
            }));
            let fields = schema["fields"].as_array_mut().unwrap();
            let next = 1 + fields
                .iter()
                .position(|f| f["name"] == "operation")
                .unwrap();
            fields.splice(next..next, row_exists::fields());
        }
        let pg = matches!(self.0, Database::Postgres);
        let namespace = self.0.namespace();
        let schemas = pg || matches!(self.0, Database::Mssql | Database::Oracle);
        let fields = schema["fields"].as_array_mut().unwrap();
        let show = json!({"operation":["function","procedure"]});
        fields.extend([
            json!({"name":"routineNamespace","label":if schemas {"Schema"} else {"Database"},"type":"string","runtimeExpression":false,"required":true,"showIf":show}),
            json!({"name":"routine","label":"Routine name","type":"string","runtimeExpression":false,"required":true,"showIf":show}),
            json!({"name":"routineMode","label":"Run","type":"select","default":"once","runtimeExpression":false,"options":[{"value":"once","label":"Once"},{"value":"each","label":"For each input item"}],"showIf":show}),
            json!({"name":"arguments","label":"Ordered arguments","type":"databaseArguments","showIf":show}),
        ]);
        if schemas {
            fields.push(json!({"name":"returns","label":"Return","type":"select","runtimeExpression":false,"default":"scalar","options":[{"value":"scalar","label":"Scalar"},{"value":"rows","label":"Return rows"}],"showIf":{"operation":["function"]}}));
        }
        let examples = schema["examples"].as_array_mut().unwrap();
        for op in ["count", "update", "delete"] {
            let mut example = json!({"operation":op,"namespace":namespace,"relation":"orders","filters":[{"column":"id","operator":"eq","value":"{{ $json.id }}"}]});
            if op == "update" {
                example["writeFields"] = json!([{"column":"status","literal":"exported"}]);
            }
            examples.push(example);
        }
        for (op, name) in [("function", "price"), ("procedure", "finalize_order")] {
            examples.push(json!({"operation":op,"routineNamespace":namespace,"routine":name,"arguments":[{"expression":"{{ $json.id }}"}]}));
        }
        d
    }

    fn output_ports(&self, config: &Value) -> Vec<String> {
        if operation(config) == "exists" {
            if self.1 {
                Routing::ports(config)
            } else {
                vec!["true".into(), "false".into()]
            }
        } else {
            self.0.output_ports(config)
        }
    }

    fn check_config(&self, config: &Value) -> Result<(), String> {
        match operation(config) {
            "exists" => {
                self.exists_output(config)?;
                Selection::target(self.0, config).map(drop)
            }
            "count" | "delete" => Selection::target(self.0, config).map(drop),
            "update" => {
                Selection::target(self.0, config)?;
                write_fields(self.0, &json!({"writeFields":config["writeFields"]}), None).map(drop)
            }
            "function" | "procedure" => routine::statement(self.0, config, None).map(drop),
            "query" | "execute" | "select" | "insert" | "upsert" => self.0.check_config(config),
            _ => Err("select a database operation".into()),
        }
    }

    fn check_config_with_bindings(
        &self,
        config: &Value,
        bindings: &Map<String, Value>,
    ) -> Result<(), String> {
        if legacy(config) {
            return self.0.check_config_with_bindings(config, bindings);
        }
        if is_routine(config) {
            return self.check_config(config);
        }
        let mut checked = config.clone();
        for name in ["namespace", "relation"] {
            if bindings.contains_key(name) {
                checked[name] = json!("bound");
            }
        }
        if bindings.contains_key("filters") {
            // Validate the target and assignments now, the actual predicate after resolution.
            checked["filters"] = json!([{"column":"bound","operator":"isNull"}]);
        }
        Selection::check_bound_filters(self.0, &checked, bindings)?;
        self.check_config(&checked)
    }

    async fn execute(&self, mut ctx: NodeContext<'_>) -> Result<NodeResult, NodeError> {
        if legacy(ctx.config) {
            return self.0.execute(ctx).await;
        }
        let config = ctx.config;
        self.check_config(config).map_err(NodeError::Config)?;
        let op = operation(config);
        let mut target = (!is_routine(config))
            .then(|| Selection::target(self.0, config))
            .transpose()
            .map_err(NodeError::Config)?;
        let items = ctx.take_main();
        let mut output = Output::default();
        let mut sources = ctx.output_sources();
        let routing = if op == "exists" {
            self.exists_output(config).map_err(NodeError::Config)?
        } else {
            Routing::default()
        };
        let mut routed: wormation_nodes::PortItems = BTreeMap::new();
        if !items.is_empty() {
            let credential = crate::credential(&ctx, self.0.credential_kind()).await?;
            let scope = ctx.scope();
            let batch = async {
                let mut conn = self
                    .0
                    .connect(&credential)
                    .await
                    .map_err(NodeError::Execution)?;
                let redact = |e: String| NodeError::Execution(credential.secrets.redact(&e));
                let mut tx = conn.begin().await.map_err(redact)?;
                if let Some(target) = &mut target {
                    target.types = oracle::columns(&mut tx, config).await.map_err(redact)?;
                }
                let mut decisions = Vec::with_capacity(items.len().min(MAX_ROWS));
                let limit = if target.is_none() && config["routineMode"] != "each" {
                    1
                } else {
                    items.len()
                };
                for (i, item) in items.iter().take(limit).enumerate() {
                    let fail = |e: String| NodeError::item(i, credential.secrets.redact(&e));
                    let current = scope.item(item, &items, i);
                    let start = output.rows.len();
                    match &target {
                        Some(target) if op == "exists" => {
                            output.account(item, i).map_err(fail)?;
                            let statement = target.probe(&current).map_err(fail)?;
                            decisions.push(
                                tx.invoke(&statement, &mut output, Response::Probe)
                                    .await
                                    .map_err(fail)?,
                            );
                        }
                        Some(target) => {
                            let statement = target.action(config, &current).map_err(fail)?;
                            tx.run(&statement, &mut output).await.map_err(fail)?;
                            if op == "count" {
                                check_count(output.rows.get(start).unwrap_or(&Value::Null))
                                    .map_err(fail)?;
                            }
                        }
                        None => {
                            let statement =
                                routine::statement(self.0, config, Some(&current)).map_err(fail)?;
                            let response = if op == "procedure" {
                                Response::Procedure
                            } else {
                                Response::Normal
                            };
                            tx.invoke(&statement, &mut output, response)
                                .await
                                .map_err(fail)?;
                            if op == "function"
                                && config["returns"] != "rows"
                                && output.rows.len() != start + 1
                            {
                                return Err(fail(
                                    "expected one scalar; choose Return rows for sets".into(),
                                ));
                            }
                        }
                    }
                    for _ in start..output.rows.len() {
                        sources.record("main", (0, i), None);
                    }
                }
                tx.commit().await.map_err(redact)?;
                Ok::<_, NodeError>(decisions)
            };
            let decisions = tokio::select! {
                biased;
                _ = ctx.cancellation.cancelled(), if matches!(self.0,Database::Oracle) => return Err(NodeError::Execution("Oracle execution cancelled".into())),
                result = tokio::time::timeout(crate::TIMEOUT,batch) => result
                    .map_err(|_| NodeError::Execution("database operation timed out".into()))??,
            };
            for (index, (item, hit)) in items.into_iter().zip(decisions).enumerate() {
                if let Some(port) = routing.port(hit) {
                    sources.record(port, (0, index), None);
                    routed.entry(port.into()).or_default().push(item);
                }
            }
            ctx.record_sources(sources);
        }
        if op != "exists" {
            return Ok(NodeResult::Output(BTreeMap::from([(
                "main".into(),
                output.rows,
            )])));
        }
        for port in Routing::ports(config) {
            routed.entry(port).or_default();
        }
        Ok(NodeResult::Output(routed))
    }
}
