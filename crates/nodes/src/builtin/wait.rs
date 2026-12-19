//! Wait: pauses the run without occupying a worker.

use std::time::Duration;

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::json;

use super::descriptor;
use crate::util::{config, schema};
use crate::{Node, NodeContext, NodeDescriptor, NodeError, NodeResult};

pub struct Wait;

/// Shorter waits sleep inline; longer ones suspend the run.
const INLINE_LIMIT: Duration = Duration::from_secs(2);
const MAX_WAIT: Duration = Duration::from_secs(30 * 24 * 3600);

#[derive(Debug, Default, Deserialize)]
struct Config {
    #[serde(default)]
    amount: f64,
    #[serde(default)]
    unit: Unit,
}

#[derive(Debug, Default, Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
enum Unit {
    #[default]
    Seconds,
    Minutes,
    Hours,
    Days,
}

impl Config {
    fn duration(&self) -> Result<Duration, NodeError> {
        let factor = match self.unit {
            Unit::Seconds => 1.0,
            Unit::Minutes => 60.0,
            Unit::Hours => 3600.0,
            Unit::Days => 86400.0,
        };
        let secs = self.amount * factor;
        if !secs.is_finite() || secs < 0.0 {
            return Err(NodeError::Config("amount must be zero or positive".into()));
        }
        let duration = Duration::from_secs_f64(secs);
        if duration > MAX_WAIT {
            return Err(NodeError::Config("waits are limited to 30 days".into()));
        }
        Ok(duration)
    }
}

#[async_trait]
impl Node for Wait {
    fn descriptor(&self) -> NodeDescriptor {
        descriptor(
            "core.wait",
            "Wait",
            "Flow",
            "Pauses the run for a while, then passes the items on. Long waits free the worker.",
            "hourglass",
            schema::form(vec![
                schema::with(
                    schema::field("amount", "Amount", "number"),
                    "default",
                    json!(1),
                ),
                schema::select(
                    "unit",
                    "Unit",
                    &[
                        ("seconds", "Seconds"),
                        ("minutes", "Minutes"),
                        ("hours", "Hours"),
                        ("days", "Days"),
                    ],
                    "seconds",
                ),
            ]),
        )
    }

    async fn execute(&self, mut ctx: NodeContext<'_>) -> Result<NodeResult, NodeError> {
        let duration = config::<Config>(ctx.config)?.duration()?;
        if !ctx.resumed {
            if duration > INLINE_LIMIT {
                let until = chrono::Utc::now()
                    + chrono::Duration::from_std(duration).expect("bounded by MAX_WAIT");
                return Ok(NodeResult::Suspend { until });
            }
            tokio::time::sleep(duration).await;
        }
        Ok(NodeResult::main(ctx.pass_through_main()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::builtin::test_support::{ctx, port};

    #[tokio::test]
    async fn suspends_long_waits_and_resumes() {
        let config = json!({ "amount": 5, "unit": "minutes" });
        let out = Wait.execute(ctx(&config, vec![json!({})])).await.unwrap();
        assert!(matches!(out, NodeResult::Suspend { .. }));

        let mut resumed = ctx(&config, vec![json!({ "a": 1 })]);
        resumed.resumed = true;
        assert_eq!(
            port(Wait.execute(resumed).await.unwrap(), "main"),
            vec![json!({ "a": 1 })]
        );
    }

    #[tokio::test]
    async fn short_waits_sleep_inline() {
        let config = json!({ "amount": 0.01 });
        assert_eq!(
            port(
                Wait.execute(ctx(&config, vec![json!({})])).await.unwrap(),
                "main"
            )
            .len(),
            1
        );
    }

    #[tokio::test]
    async fn rejects_bad_durations() {
        let config = json!({ "amount": 31, "unit": "days" });
        assert!(matches!(
            Wait.execute(ctx(&config, vec![])).await,
            Err(NodeError::Config(_))
        ));
    }
}
