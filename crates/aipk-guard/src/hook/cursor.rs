//! Cursor hook codec (E5-06).
//!
//! Checked on 2026-12-11 against the Cursor hooks documentation (cursor.com/docs/agent/hooks now
//! redirects to docs.grok.com/build/agents-window/hooks): `.cursor/hooks.json` (project, runs
//! from the project root) and `~/.cursor/hooks.json` (user), `{"version": 1, "hooks":
//! {"beforeShellExecution": [{"command", "matcher"?, "timeout"?}]}}`. Input: base fields
//! (`hook_event_name`, `workspace_roots`, …) plus `command`, `cwd`, `sandbox`. Output:
//! `{"permission": "allow"|"deny"|"ask", "user_message", "agent_message"}`; exit 2 = deny;
//! **invalid JSON blocks** a permission hook, so we always print JSON.
//!
//! `beforeMCPExecution` (checked on 2026-12-22): `tool_name`, `tool_input`, `mcp_server_name`; the
//! same output.
//!
//! Mapping: our `allow` → `{"continue": true}` without a permission (we never auto-approve);
//! `warn` → the same plus `agent_message`; `ask` → `ask`; `deny` → `deny`.

use super::claude_code::reason;
use super::{HookEvent, HookOutput};
use crate::engine::{Action, ToolEvent, Verdict};
use aipk_core::build::PackageMeta;
use aipk_core::model::Decision;
use serde_json::{json, Value};
use std::path::PathBuf;

pub fn decode(input: &Value, event: Option<&str>) -> Result<HookEvent, String> {
    let name = input
        .get("hook_event_name")
        .and_then(Value::as_str)
        .or(event)
        .ok_or("no hook_event_name in input")?;
    let s = |k: &str| input.get(k).and_then(Value::as_str).map(String::from);
    let action = match name {
        "beforeShellExecution" => Action::Shell {
            command: s("command").ok_or("beforeShellExecution without command")?,
        },
        // `command` here is how the server is launched, not what the agent runs
        "beforeMCPExecution" => Action::Mcp {
            server: s("mcp_server_name").unwrap_or_default(),
            tool: s("tool_name").ok_or("beforeMCPExecution without tool_name")?,
        },
        _ => return Ok(HookEvent::Ignore),
    };
    let cwd = input
        .get("cwd")
        .and_then(Value::as_str)
        .filter(|c| !c.is_empty())
        .or_else(|| {
            input
                .get("workspace_roots")
                .and_then(Value::as_array)
                .and_then(|a| a.first())
                .and_then(Value::as_str)
        })
        .unwrap_or(".");
    Ok(HookEvent::PreTool(ToolEvent {
        action,
        cwd: PathBuf::from(cwd),
        user: std::env::var("AIPK_USER").ok(),
    }))
}

fn out(v: Value) -> HookOutput {
    HookOutput {
        stdout: v.to_string(),
        ..Default::default()
    }
}

pub fn encode_pre(v: &Verdict, meta: &PackageMeta) -> HookOutput {
    let r = reason(v, meta);
    match v.decision {
        Decision::Allow => out(json!({ "continue": true })),
        Decision::Warn => out(json!({ "continue": true, "agent_message": r })),
        Decision::Ask => out(json!({ "permission": "ask", "user_message": r, "agent_message": r })),
        Decision::Deny => {
            out(json!({ "permission": "deny", "user_message": r, "agent_message": r }))
        }
    }
}

/// Cursor has no context-injection event we use; print a neutral answer.
pub fn encode_context(_event: &str, _text: &str) -> HookOutput {
    out(json!({ "continue": true }))
}

pub fn encode_error(d: Decision, msg: &str) -> HookOutput {
    match d {
        Decision::Ask | Decision::Deny => {
            out(json!({ "permission": "ask", "user_message": msg, "agent_message": msg }))
        }
        _ => out(json!({ "continue": true })),
    }
}
