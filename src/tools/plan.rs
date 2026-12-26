//! MCP tools exposing the `open_code_plan` command and saved plans.

use std::sync::Arc;

use anyhow::anyhow;
use serde_json::json;

use super::{object_schema, opt_str, ToolRegistry};
use crate::commands::{PlanCommand, PlanMetaView};
use crate::mcp::protocol::CallToolResult;

pub fn register(registry: &Arc<ToolRegistry>, plans: Arc<PlanCommand>, hotkey: String) {
    {
        let plans = plans.clone();
        let hotkey = hotkey.clone();
        registry.register_fn(
            "open_code_plan",
            "Execute the IDE `open_code_plan` command: create a new structured implementation plan in `.mcp-ide/plans/`, mark it as the current plan and return it. In the desktop UI the same command is bound to a hotkey.",
            object_schema(
                json!({
                    "topic": {"type": "string", "description": "Short title/goal of the plan"},
                    "context": {"type": "string", "description": "Optional context to seed the plan with"}
                }),
                &[],
            ),
            move |args| {
                let plans = plans.clone();
                let hotkey = hotkey.clone();
                async move {
                    let topic = opt_str(&args, "topic").map(str::to_string);
                    let context = opt_str(&args, "context").map(str::to_string);
                    let plan = plans.open_code_plan(topic.as_deref(), context.as_deref())?;
                    Ok(CallToolResult::json(&json!({
                        "plan": plan,
                        "hotkey": hotkey,
                    })))
                }
            },
        );
    }

    {
        let plans = plans.clone();
        registry.register_fn(
            "code_plan_get",
            "Return the current code plan, or a specific plan by workspace-relative path.",
            object_schema(json!({"path": {"type": "string", "description": "Optional plan path; defaults to the current plan"}}), &[]),
            move |args| {
                let plans = plans.clone();
                async move {
                    if let Some(path) = opt_str(&args, "path") {
                        let plan = plans
                            .list()
                            .into_iter()
                            .find(|p| p.path == path)
                            .ok_or_else(|| anyhow!("plan `{path}` not found"))?;
                        return Ok(CallToolResult::json(&plan));
                    }
                    match plans.current() {
                        Some(plan) => Ok(CallToolResult::json(&plan)),
                        None => Ok(CallToolResult::error(
                            "No current code plan. Run open_code_plan (Ctrl+Alt+P in the UI) first.",
                        )),
                    }
                }
            },
        );
    }

    registry.register_fn(
        "code_plan_list",
        "List saved code plans in the workspace, newest first.",
        object_schema(json!({}), &[]),
        move |_args| {
            let plans = plans.clone();
            async move {
                Ok(CallToolResult::json(
                    &plans
                        .list()
                        .into_iter()
                        .map(PlanMetaView::from)
                        .collect::<Vec<_>>(),
                ))
            }
        },
    );
}
