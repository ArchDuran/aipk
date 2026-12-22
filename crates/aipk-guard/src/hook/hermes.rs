//! Hermes Agent hook codec (E5-08).
//!
//! Checked on 2026-12-11 against hermesagent.com/docs/user-guide/features/hooks (Shell Hooks):
//! `hooks:` in `~/.hermes/config.yaml`, `pre_tool_call: [{matcher (regex), command, timeout}]`.
//! stdin: `hook_event_name`, `tool_name`, `tool_input`, `session_id`, `cwd`. The terminal tool is
//! `terminal` with `tool_input.command`; file tools `write_file` and `patch`. A `pre_tool_call`
//! hook blocks with the Claude-style `{"decision": "block", "reason"}` (or exit 2); other
//! failures fail open. There is **no `ask`**: our `ask` becomes a block asking for the user's
//! explicit confirmation. Each `(event, command)` pair is approved by the user on first use.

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
    if name != "pre_tool_call" {
        return Ok(HookEvent::Ignore);
    }
    let tool = input
        .get("tool_name")
        .and_then(Value::as_str)
        .ok_or("pre_tool_call without tool_name")?;
    let ti = input.get("tool_input").cloned().unwrap_or(Value::Null);
    let s = |k: &str| ti.get(k).and_then(Value::as_str).map(String::from);
    let action = match tool {
        "terminal" => Action::Shell {
            command: s("command").ok_or("terminal without tool_input.command")?,
        },
        "read_file" => Action::FileRead {
            paths: vec![s("path")
                .or_else(|| s("file_path"))
                .ok_or("read_file without a path")?],
        },
        "write_file" | "patch" => Action::FileWrite {
            paths: vec![s("path")
                .or_else(|| s("file_path"))
                .ok_or_else(|| format!("{tool} without a path"))?],
        },
        t => match t.strip_prefix("mcp_") {
            // Hermes names MCP tools mcp_<server>_<tool>; the split is ambiguous, keep it whole
            Some(rest) => Action::Mcp {
                server: rest.split('_').next().unwrap_or(rest).into(),
                tool: rest.into(),
            },
            None => return Ok(HookEvent::Ignore),
        },
    };
    Ok(HookEvent::PreTool(ToolEvent {
        action,
        cwd: PathBuf::from(input.get("cwd").and_then(Value::as_str).unwrap_or(".")),
        user: std::env::var("AIPK_USER").ok(),
    }))
}

const NEEDS_CONFIRMATION: &str = "Нужно явное подтверждение пользователя (Hermes не умеет спрашивать из хука, поэтому действие остановлено). Объясни пользователю причину ниже; если он явно подтвердит, он выполнит действие сам.";

fn block(text: String) -> HookOutput {
    HookOutput {
        stdout: json!({ "decision": "block", "reason": text }).to_string(),
        ..Default::default()
    }
}

pub fn encode_pre(v: &Verdict, meta: &PackageMeta) -> HookOutput {
    match v.decision {
        Decision::Allow | Decision::Warn => HookOutput::default(),
        Decision::Deny => block(reason(v, meta)),
        Decision::Ask => block(format!("{NEEDS_CONFIRMATION}\n{}", reason(v, meta))),
    }
}

pub fn encode_context(_event: &str, _text: &str) -> HookOutput {
    HookOutput::default()
}

pub fn encode_error(d: Decision, msg: &str) -> HookOutput {
    match d {
        Decision::Ask | Decision::Deny => block(format!("{NEEDS_CONFIRMATION}\n{msg}")),
        _ => HookOutput::default(),
    }
}
