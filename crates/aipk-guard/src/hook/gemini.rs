//! Gemini CLI hook codec (E5-07).
//!
//! Checked on 2026-12-11 against geminicli.com/docs/hooks/ and /docs/hooks/reference/: hooks in
//! `settings.json` (`.gemini/` project, `~/.gemini/` user) under `hooks.BeforeTool[] = {matcher
//! (regex), hooks: [{type: "command", command, name, timeout}]}`. Input: `session_id`, `cwd`,
//! `hook_event_name`, `tool_name`, `tool_input`. Tools (/docs/reference/tools/):
//! `run_shell_command {command, dir_path}`, `write_file {file_path}`, `replace {file_path}`.
//! Output (exit 0): `{"decision": "allow"|"deny", "reason", "systemMessage"}`; non-JSON stdout =
//! allow. There is **no `ask`**: like Codex, our `ask` becomes `deny` with a request to get the
//! user's explicit confirmation. Note: the site says Gemini CLI was replaced by Antigravity CLI
//! for unpaid and Google One users on 2026-06-18; this codec covers Gemini CLI only.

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
    if name != "BeforeTool" {
        return Ok(HookEvent::Ignore);
    }
    let tool = input
        .get("tool_name")
        .and_then(Value::as_str)
        .ok_or("BeforeTool without tool_name")?;
    let ti = input.get("tool_input").cloned().unwrap_or(Value::Null);
    let s = |k: &str| ti.get(k).and_then(Value::as_str).map(String::from);
    let mut cwd = PathBuf::from(input.get("cwd").and_then(Value::as_str).unwrap_or("."));
    let action = match tool {
        "run_shell_command" => {
            if let Some(d) = s("dir_path") {
                cwd = cwd.join(d);
            }
            Action::Shell {
                command: s("command").ok_or("run_shell_command without command")?,
            }
        }
        "write_file" | "replace" => Action::FileWrite {
            paths: vec![s("file_path").ok_or_else(|| format!("{tool} without file_path"))?],
        },
        "read_file" => Action::FileRead {
            paths: vec![s("file_path")
                .or_else(|| s("absolute_path"))
                .ok_or("read_file without file_path")?],
        },
        // MCP tools are `mcp_<server>_<tool>`; the server name has no underscore (docs, 2026-12-22)
        t => match t.strip_prefix("mcp_").and_then(|r| r.split_once('_')) {
            Some((server, tool)) => Action::Mcp {
                server: server.into(),
                tool: tool.into(),
            },
            None => return Ok(HookEvent::Ignore),
        },
    };
    Ok(HookEvent::PreTool(ToolEvent {
        action,
        cwd,
        user: std::env::var("AIPK_USER").ok(),
    }))
}

const NEEDS_CONFIRMATION: &str = "Нужно явное подтверждение пользователя (Gemini CLI не умеет спрашивать из хука, поэтому действие остановлено). Объясни пользователю причину ниже; если он явно подтвердит, он выполнит действие сам.";

fn deny(text: String) -> HookOutput {
    HookOutput {
        stdout: json!({ "decision": "deny", "reason": text }).to_string(),
        ..Default::default()
    }
}

pub fn encode_pre(v: &Verdict, meta: &PackageMeta) -> HookOutput {
    match v.decision {
        Decision::Allow => HookOutput::default(),
        Decision::Warn => HookOutput {
            stdout: json!({ "systemMessage": reason(v, meta) }).to_string(),
            ..Default::default()
        },
        Decision::Deny => deny(reason(v, meta)),
        Decision::Ask => deny(format!("{NEEDS_CONFIRMATION}\n{}", reason(v, meta))),
    }
}

pub fn encode_context(_event: &str, _text: &str) -> HookOutput {
    HookOutput::default()
}

pub fn encode_error(d: Decision, msg: &str) -> HookOutput {
    match d {
        Decision::Ask | Decision::Deny => deny(format!("{NEEDS_CONFIRMATION}\n{msg}")),
        _ => HookOutput::default(),
    }
}
