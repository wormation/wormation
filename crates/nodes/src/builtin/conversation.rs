use async_trait::async_trait;
use serde_json::{Value, json};
use wormation_expr::render;
use wormation_triggers::{CONVERSATION, CONVERSATION_REPLY};

use super::descriptor;
use crate::util::schema;
use crate::{Node, NodeContext, NodeDescriptor, NodeError, NodeResult};

const REPLY_EXPRESSION: &str = "{{ $json.text }}";

pub struct Conversation;

#[async_trait]
impl Node for Conversation {
    fn descriptor(&self) -> NodeDescriptor {
        NodeDescriptor {
            inputs: vec![],
            trigger: true,
            ..descriptor(
                CONVERSATION,
                "Conversation Trigger",
                "Triggers",
                "Start a run from Workflow Chat with the message and conversation ID.",
                "message-square",
                schema::form(vec![]),
            )
        }
    }

    async fn execute(&self, mut ctx: NodeContext<'_>) -> Result<NodeResult, NodeError> {
        Ok(NodeResult::main(ctx.take_main()))
    }
}

pub struct Reply;

#[async_trait]
impl Node for Reply {
    fn descriptor(&self) -> NodeDescriptor {
        descriptor(
            CONVERSATION_REPLY,
            "Reply to Conversation",
            "Utility",
            "Return one plain-text reply to Workflow Chat when the run succeeds.",
            "message-square-reply",
            schema::form(vec![schema::with(
                schema::with(
                    schema::field("text", "Reply", "text"),
                    "expression",
                    json!(true),
                ),
                "default",
                json!(REPLY_EXPRESSION),
            )]),
        )
    }

    async fn execute(&self, mut ctx: NodeContext<'_>) -> Result<NodeResult, NodeError> {
        let items = ctx.take_main();
        let [item] = items.as_slice() else {
            return Err(NodeError::Execution(
                "reply requires exactly one input item".into(),
            ));
        };
        let scope = ctx.scope();
        let text = ctx.config["text"].as_str().unwrap_or(REPLY_EXPRESSION);
        let Value::String(reply) = render(text, &scope.item(item, &items, 0))? else {
            return Err(NodeError::Execution("reply must be text".into()));
        };
        if reply.trim().is_empty() || reply.len() > 16 * 1024 || reply.contains('\0') {
            return Err(NodeError::Execution(
                "reply requires non-empty text of at most 16 KiB".into(),
            ));
        }
        Ok(NodeResult::main(vec![json!({"text": reply})]))
    }
}
