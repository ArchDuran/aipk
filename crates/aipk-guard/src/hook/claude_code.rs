//! Claude Code hook codec.
//!
//! Format checked against https://code.claude.com/docs/en/hooks on 2026-12-10 (Claude Code
//! v2.1.328): common input `cwd`, `hook_event_name`; PreToolUse `tool_name`, `tool_input`;
//! output `hookSpecificOutput.{hookEventName, permissionDecision: allow|deny|ask|defer,
//! permissionDecisionReason, additionalContext}`; SessionStart and UserPromptSubmit take
//! `hookSpecificOutput.additionalContext`. Exit 0 with empty stdout = no decision, the normal
//! permission flow applies.
//!
//! Mapping: our `allow` → empty output (we never auto-approve: "the guard has no objection" is
//! not "approved"); `warn` → no decision, the warning goes to `additionalContext`; `ask` → `ask`;
//! `deny` → `deny` with the twin's message.

use super::{HookEvent, HookOutput};
use crate::engine::{Action, ToolEvent, Verdict};
use aipk_core::build::PackageMeta;
use aipk_core::model::{Decision, Lang};
use serde_json::{json, Value};
use std::path::PathBuf;

/// Decodes stdin. `event` from the command line wins over `hook_event_name` only if the latter is missing.
pub fn decode(input: &Value, event: Option<&str>) -> Result<HookEvent, String> {
    decode_with(input, event, tool_action)
}

/// Claude Code tools → actions; `None` = a tool the guard does not judge.
fn tool_action(tool: &str, ti: &Value) -> Result<Option<Action>, String> {
    let s = |k: &str| ti.get(k).and_then(Value::as_str).map(String::from);
    Ok(Some(match tool {
        "Bash" => Action::Shell {
            command: s("command").ok_or("Bash without tool_input.command")?,
        },
        "Write" | "Edit" | "MultiEdit" | "NotebookEdit" => {
            let path = s("file_path")
                .or_else(|| s("notebook_path"))
                .ok_or_else(|| format!("{tool} without a file path"))?;
            Action::FileWrite { paths: vec![path] }
        }
        "Read" => Action::FileRead {
            paths: vec![s("file_path").ok_or("Read without file_path")?],
        },
        t => return Ok(mcp_action(t)),
    }))
}

/// `mcp__<server>__<tool>` (the same naming in Claude Code and Codex).
pub(crate) fn mcp_action(tool: &str) -> Option<Action> {
    let rest = tool.strip_prefix("mcp__")?;
    let (server, tool) = rest.split_once("__")?;
    Some(Action::Mcp {
        server: server.into(),
        tool: tool.into(),
    })
}

/// The shared decoder of the Claude Code hook input shape (Codex uses the same shape, §E5-05).
pub(crate) fn decode_with(
    input: &Value,
    event: Option<&str>,
    tool_action: fn(&str, &Value) -> Result<Option<Action>, String>,
) -> Result<HookEvent, String> {
    let name = input
        .get("hook_event_name")
        .and_then(Value::as_str)
        .map(String::from)
        .or_else(|| event.map(normalize_event))
        .ok_or("no hook_event_name in input")?;
    let cwd = PathBuf::from(input.get("cwd").and_then(Value::as_str).unwrap_or("."));
    let user = std::env::var("AIPK_USER").ok();
    match name.as_str() {
        "PreToolUse" => {
            let tool = input
                .get("tool_name")
                .and_then(Value::as_str)
                .ok_or("PreToolUse without tool_name")?;
            let ti = input.get("tool_input").cloned().unwrap_or(Value::Null);
            let Some(action) = tool_action(tool, &ti)? else {
                return Ok(HookEvent::Ignore);
            };
            Ok(HookEvent::PreTool(ToolEvent { action, cwd, user }))
        }
        "SessionStart" => Ok(HookEvent::SessionStart {
            source: input
                .get("source")
                .and_then(Value::as_str)
                .unwrap_or("startup")
                .into(),
        }),
        "UserPromptSubmit" => Ok(HookEvent::Prompt {
            prompt: input
                .get("prompt")
                .and_then(Value::as_str)
                .unwrap_or("")
                .into(),
        }),
        _ => Ok(HookEvent::Ignore),
    }
}

/// `pre-tool-use` / `pretooluse` / `PreToolUse` → `PreToolUse`.
pub(crate) fn normalize_event(e: &str) -> String {
    match e.to_lowercase().replace(['-', '_'], "").as_str() {
        "pretooluse" => "PreToolUse".into(),
        "sessionstart" => "SessionStart".into(),
        "userpromptsubmit" => "UserPromptSubmit".into(),
        _ => e.to_string(),
    }
}

/// For harnesses whose hooks cannot ask: the block tells the agent how to get a yes.
pub(crate) fn needs_confirmation(lang: Lang, harness: &str) -> String {
    match lang {
        Lang::Ru => format!("Нужно явное подтверждение пользователя ({harness} не умеет спрашивать из хука, поэтому действие остановлено). Объясни пользователю причину ниже; если он явно подтвердит, он выполнит действие сам."),
        Lang::En => format!("This needs the user's explicit confirmation ({harness} cannot ask from a hook, so the action was stopped). Explain the reason below to the user; if they confirm, they run it themselves."),
    }
}

pub(crate) fn reason(v: &Verdict, meta: &PackageMeta) -> String {
    let who = &meta.twin.display_name;
    let (twin, basis, rule) = match meta.twin.lang() {
        Lang::Ru => (format!("Двойник «{who}»"), "Основание", "Правило"),
        Lang::En => (format!("{who}’s twin"), "Based on", "Rule"),
    };
    let mut r = format!("{twin} (aipk): {}", v.message.trim());
    if !v.claims.is_empty() {
        r.push_str(&format!("\n{basis}: {}", v.claims.join(", ")));
    }
    if !v.guards.is_empty() {
        r.push_str(&format!("\n{rule}: {}", v.guards.join(", ")));
    }
    r
}

pub fn encode_pre(v: &Verdict, meta: &PackageMeta) -> HookOutput {
    let out = match v.decision {
        Decision::Allow => return HookOutput::default(),
        Decision::Warn => {
            json!({ "hookSpecificOutput": { "hookEventName": "PreToolUse", "additionalContext": reason(v, meta) } })
        }
        Decision::Ask | Decision::Deny => json!({
            "hookSpecificOutput": {
                "hookEventName": "PreToolUse",
                "permissionDecision": if v.decision == Decision::Deny { "deny" } else { "ask" },
                "permissionDecisionReason": reason(v, meta),
            }
        }),
    };
    HookOutput {
        stdout: out.to_string(),
        ..Default::default()
    }
}

pub fn encode_context(event: &str, text: &str) -> HookOutput {
    let out =
        json!({ "hookSpecificOutput": { "hookEventName": event, "additionalContext": text } });
    HookOutput {
        stdout: out.to_string(),
        ..Default::default()
    }
}

/// The `on_error` decision for PreToolUse (other events just get nothing).
pub fn encode_error(d: Decision, msg: &str) -> HookOutput {
    match d {
        Decision::Ask | Decision::Deny => HookOutput {
            stdout: json!({ "hookSpecificOutput": { "hookEventName": "PreToolUse", "permissionDecision": "ask", "permissionDecisionReason": msg } }).to_string(),
            ..Default::default()
        },
        _ => HookOutput::default(),
    }
}

#[cfg(test)]
mod tests;
