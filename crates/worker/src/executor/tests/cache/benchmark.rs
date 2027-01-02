//! `just bench cache-lookup` runs every variant through the queue, worker and
//! checkpoint. The two comparison nodes fuse their mapping into the lookup
//! to give direct and KV the benefit of avoiding extra node checkpoints.
use super::*;
use crate::executor::tests::{LIMITS, run_once};
use std::{collections::HashMap, time::Instant};
use wormation_db::kv;
use wormation_engine::state::{Condition, KvAction, KvRequest, KvType};
use wormation_nodes::{Lookup, Node, NodeContext, NodeDescriptor, NodeError, NodeResult};

struct Baseline {
    pool: PgPool,
    kv: bool,
    descriptor: NodeDescriptor,
}

#[async_trait::async_trait]
impl Node for Baseline {
    fn descriptor(&self) -> NodeDescriptor {
        self.descriptor.clone()
    }

    async fn execute(&self, mut ctx: NodeContext<'_>) -> Result<NodeResult, NodeError> {
        let http = Lookup::new(&graph().nodes[2].config).unwrap();
        let mut orders = ctx.pass_through_main();
        let mut batch = HashMap::new();
        for order in &mut orders {
            let key = format!("product:{}", order["sku"].as_str().unwrap());
            if self.kv {
                if let Some(value) = batch.get(&key) {
                    order["product"] = Value::clone(value);
                    continue;
                }
                let result = kv::manage(
                    &self.pool,
                    TENANT,
                    KvRequest {
                        key: key.clone(),
                        action: KvAction::Get { value_only: false },
                    },
                )
                .await
                .unwrap();
                if result["found"] == true {
                    let value = result["value"].clone();
                    batch.insert(key, value.clone());
                    order["product"] = value;
                    continue;
                }
            }
            let request = http.prepare(order).unwrap();
            let product = FIXTURE.with(|call| call(&request)).unwrap().body;
            if self.kv {
                kv::manage(
                    &self.pool,
                    TENANT,
                    KvRequest {
                        key: key.clone(),
                        action: KvAction::Set {
                            value: product.clone(),
                            value_type: KvType::Object,
                            condition: Condition::Always,
                            ttl: Some(3600),
                            preserve_expiry: false,
                        },
                    },
                )
                .await
                .unwrap();
                batch.insert(key, product.clone());
            }
            order["product"] = product;
        }
        Ok(NodeResult::main(orders))
    }
}

async fn sample(pool: &PgPool, registry: &Registry, flow: Uuid, input: &Value, worker: &str) {
    let id = queue::enqueue(
        pool,
        TENANT,
        flow,
        Start::new("bench", RunMode::Trigger),
        input,
        None,
    )
    .await
    .unwrap()
    .unwrap();
    let job = queue::claim_next(pool, worker).await.unwrap().unwrap();
    assert_eq!(job.id, id);
    let claim = job.claim();
    assert_eq!(
        run_once(pool, registry, LIMITS, job).await,
        Outcome::Succeeded
    );
    let rows = queue::port_items(pool, TENANT, id, "catalog", "main")
        .await
        .unwrap();
    assert_eq!(rows.len(), input.as_array().unwrap().len());
    for (i, row) in rows.iter().enumerate() {
        assert_eq!(row["product"]["id"], input[i]["sku"]);
        assert_eq!(row["qty"], input[i]["qty"]);
    }
    queue::finish(pool, claim, RunStatus::Succeeded, None)
        .await
        .unwrap();
}

fn rss_kib() -> u64 {
    let out = std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
        .unwrap();
    String::from_utf8(out.stdout)
        .unwrap()
        .trim()
        .parse()
        .unwrap()
}

async fn wal(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT pg_wal_lsn_diff(pg_current_wal_insert_lsn(),'0/0')::bigint")
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "run with just bench cache-lookup"]
async fn cache_lookup_benchmark(pool: PgPool) {
    let Some(path) = std::env::var_os("WORMATION_CACHE_BENCH") else {
        return;
    };
    let runs = std::env::var("BENCH_CACHE_RUNS")
        .ok()
        .map(|n| n.parse::<usize>().unwrap())
        .unwrap_or(100);
    assert!((1..=400).contains(&runs));
    let pool = super::super::mapping::versioned_pool(pool).await;
    let pool = wormation_db::pool_options(5)
        .connect_with(pool.connect_options().as_ref().clone())
        .await
        .unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    let fixture = Arc::new(move |request: &reqwest::Request| {
        counter.fetch_add(1, Ordering::Relaxed);
        let sku = request.url().query_pairs().next().unwrap().1;
        Ok(LookupResult {
            body: json!({"id":sku,"description":"x".repeat(512)}),
            freshness: Ok(chrono::Utc::now() + chrono::Duration::minutes(10)),
        })
    });
    let mut results = Vec::new();
    let tail = std::env::var("BENCH_CACHE_TAIL")
        .ok()
        .map(|n| n.parse::<usize>().unwrap())
        .unwrap_or(0);
    assert!(tail <= 100);
    for variant in ["direct", "kv", "cache"] {
        let mut registry = Registry::with_builtins(&BuiltinOptions::default());
        let mut definition = graph();
        if variant != "cache" {
            let mut descriptor = registry.get("core.noop").unwrap().descriptor();
            descriptor.kind = "benchmark.catalog".into();
            registry.register(Arc::new(Baseline {
                pool: pool.clone(),
                kv: variant == "kv",
                descriptor,
            }));
            definition.nodes.truncate(2);
            definition.edges.truncate(1);
            definition.nodes[1] = node("catalog", "benchmark.catalog", json!({}));
        }
        let mut previous = "catalog".to_owned();
        for index in 0..tail {
            let id = format!("tail{index}");
            definition.nodes.push(node(&id, "core.noop", json!({})));
            definition.edges.push(Edge::new(previous, &id));
            previous = id;
        }
        let flow = flows::save(
            &pool,
            TENANT,
            flows::Save {
                id: None,
                name: variant,
                definition: &definition,
                enabled: true,
                settings: None,
                credentials: &[],
                registrations: &[],
            },
        )
        .await
        .unwrap()
        .unwrap()
        .id;
        let measure = |orders, worker| {
            let fixture = fixture.clone();
            let registry = &registry;
            let pool = &pool;
            async move {
                FIXTURE
                    .scope(fixture, sample(pool, registry, flow, &orders, worker))
                    .await
            }
        };
        for phase in ["cold", "mixed", "warm"] {
            let mut times = Vec::new();
            let mut bytes = 0;
            let mut peak = 0;
            let mut requests = 0;
            for i in 0..runs {
                let a = format!("a{i:04}");
                let b = format!("b{i:04}");
                let batch = json!([{"sku":a,"qty":2},{"sku":b,"qty":3},{"sku":a,"qty":7}]);
                if phase != "cold" {
                    if variant == "cache" {
                        node_cache::clear(&pool, TENANT, flow, "catalog", 1, None)
                            .await
                            .unwrap();
                    }
                    if variant == "kv" {
                        sqlx::query("DELETE FROM kv_entries WHERE tenant_id=$1 AND key=ANY($2)")
                            .bind(TENANT)
                            .bind(vec![format!("product:{a}"), format!("product:{b}")])
                            .execute(&pool)
                            .await
                            .unwrap();
                    }
                    measure(
                        if phase == "mixed" {
                            json!([{"sku":b,"qty":3}])
                        } else {
                            batch.clone()
                        },
                        "seed",
                    )
                    .await;
                }
                calls.store(0, Ordering::Relaxed);
                let start_wal = wal(&pool).await;
                let start = Instant::now();
                measure(batch, if i % 2 == 0 { "a" } else { "b" }).await;
                times.push(start.elapsed().as_secs_f64() * 1000.);
                bytes += wal(&pool).await - start_wal;
                requests += calls.load(Ordering::Relaxed);
                peak = peak.max(rss_kib());
            }
            assert_eq!(
                requests,
                runs * match (variant, phase) {
                    ("direct", _) => 3,
                    (_, "cold") => 2,
                    (_, "mixed") => 1,
                    _ => 0,
                }
            );
            times.sort_by(f64::total_cmp);
            let row = json!({"variant":variant,"phase":phase,"runs":runs,"requests":requests,"tail":tail,
                "p50_ms":times[runs.div_ceil(2)-1],"p99_ms":times[(runs*99).div_ceil(100)-1],
                "runs_per_second":1000.*runs as f64/times.iter().sum::<f64>(),
                "wal_bytes":bytes,"peak_sampled_rss_kib":peak});
            println!("{row}");
            results.push(row);
        }
    }
    std::fs::write(path, serde_json::to_string_pretty(&results).unwrap()).unwrap();
}
