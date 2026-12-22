//! Codex hook codec (E5-05).
//!
//! Format checked against https://learn.chatgpt.com/docs/hooks (formerly
//! developers.openai.com/codex/hooks) on 2026-12-11: the input and output follow the Claude Code
//! shape — `hook_event_name`, `cwd`, PreToolUse `tool_name` + `tool_input`; the answer is
//! `hookSpecificOutput.{hookEventName, permissionDecision, permissionDecisionReason,
//! additionalContext}`; exit 0 with no output = continue. Differences that matter here:
//! - shell is `Bash` with `tool_input.command` (a string); file edits come as `apply_patch` whose
//!   `tool_input.command` is the whole patch (`*** Update File: <path>` …);
//! - `permissionDecision: "ask"` is **not supported** yet: Codex marks the hook as failed and runs
//!   the tool. So our `ask` becomes `deny` with a reason that tells the model to get the user's
//!   explicit confirmation — never a silent pass;
//! - hooks run in the session `cwd`; there is no project-dir variable, so `--pkg` may be relative
//!   and is resolved upwards from `cwd` (`super::resolve_pkg`).

use super::claude_code::{decode_with, mcp_action, reason};
use super::{HookEvent, HookOutput};
use crate::engine::{Action, Verdict};
use aipk_core::build::PackageMeta;
use aipk_core::model::Decision;
use serde_json::{json, Value};

pub fn decode(input: &Value, event: Option<&str>) -> Result<HookEvent, String> {
    decode_with(input, event, tool_action)
}

fn tool_action(tool: &str, ti: &Value) -> Result<Option<Action>, String> {
    let command = || {
        ti.get("command")
            .and_then(Value::as_str)
            .map(String::from)
            .ok_or_else(|| format!("{tool} without tool_input.command"))
    };
    Ok(Some(match tool {
        "Bash" | "shell" | "local_shell" => Action::Shell {
            command: command()?,
        },
        "apply_patch" | "Edit" | "Write" => {
            let paths = patch_paths(&command()?);
            if paths.is_empty() {
                return Err(format!("{tool}: no file paths in the patch"));
            }
            Action::FileWrite { paths }
        }
        t => return Ok(mcp_action(t)),
    }))
}

/// Paths a Codex patch touches: `*** Add File:`, `*** Update File:`, `*** Delete File:`,
/// `*** Move to:`.
pub fn patch_paths(patch: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in patch.lines() {
        let line = line.trim_end();
        for prefix in [
            "*** Add File: ",
            "*** Update File: ",
            "*** Delete File: ",
            "*** Move to: ",
        ] {
            if let Some(p) = line.strip_prefix(prefix) {
                let p = p.trim().to_string();
                if !p.is_empty() && !out.contains(&p) {
                    out.push(p);
                }
            }
        }
    }
    out
}

fn deny(text: String) -> HookOutput {
    HookOutput {
        stdout: json!({
            "hookSpecificOutput": {
                "hookEventName": "PreToolUse",
                "permissionDecision": "deny",
                "permissionDecisionReason": text,
            }
        })
        .to_string(),
        ..Default::default()
    }
}

const NEEDS_CONFIRMATION: &str = "Нужно явное подтверждение пользователя (Codex не умеет спрашивать из хука, поэтому команда остановлена). Объясни пользователю причину ниже; если он явно подтвердит, он запустит команду сам.";

pub fn encode_pre(v: &Verdict, meta: &PackageMeta) -> HookOutput {
    match v.decision {
        Decision::Allow => HookOutput::default(),
        Decision::Warn => super::claude_code::encode_pre(v, meta),
        Decision::Deny => deny(reason(v, meta)),
        Decision::Ask => deny(format!("{NEEDS_CONFIRMATION}\n{}", reason(v, meta))),
    }
}

pub fn encode_error(d: Decision, msg: &str) -> HookOutput {
    match d {
        Decision::Ask | Decision::Deny => deny(format!("{NEEDS_CONFIRMATION}\n{msg}")),
        _ => HookOutput::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patch_paths_are_found() {
        let patch = "*** Begin Patch\n*** Update File: k8s/redis-cache-3.yaml\n@@\n-a\n+b\n*** Add File: docs/x.md\n+hi\n*** Update File: old.txt\n*** Move to: new.txt\n*** End Patch\n";
        assert_eq!(
            patch_paths(patch),
            ["k8s/redis-cache-3.yaml", "docs/x.md", "old.txt", "new.txt"]
        );
    }

    #[test]
    fn decodes_bash_apply_patch_and_mcp() {
        let ev = |tool: &str, ti: Value| {
            decode(
                &json!({"hook_event_name": "PreToolUse", "cwd": "/r", "tool_name": tool, "tool_input": ti, "turn_id": "t"}),
                None,
            )
            .unwrap()
        };
        match ev("Bash", json!({"command": "kubectl get pods"})) {
            HookEvent::PreTool(t) => {
                assert!(
                    matches!(t.action, Action::Shell { command } if command == "kubectl get pods")
                )
            }
            other => panic!("{other:?}"),
        }
        match ev(
            "apply_patch",
            json!({"command": "*** Begin Patch\n*** Update File: terraform/prod/main.tf\n*** End Patch"}),
        ) {
            HookEvent::PreTool(t) => {
                assert!(
                    matches!(t.action, Action::FileWrite { paths } if paths == ["terraform/prod/main.tf"])
                )
            }
            other => panic!("{other:?}"),
        }
        assert!(matches!(
            ev("mcp__ivan__ask", json!({})),
            HookEvent::PreTool(_)
        ));
        assert!(matches!(ev("update_plan", json!({})), HookEvent::Ignore));
    }
}
